/// Coarse state of the enabled local Wi-Fi interfaces.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WifiConnectivity {
    Connected,
    NotConnected,
    Unknown(WifiUnknownReason),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WifiUnknownReason {
    Unsupported,
    ApiFailure,
    IndeterminateState,
}

impl WifiUnknownReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::ApiFailure => "api_failure",
            Self::IndeterminateState => "indeterminate_state",
        }
    }
}

/// Take one Wi-Fi connection-state reading after the caller grants permission.
/// This describes Wi-Fi association state. Internet reachability is outside its scope.
pub fn poll_wifi_connectivity() -> WifiConnectivity {
    #[cfg(windows)]
    {
        native::poll()
    }
    #[cfg(not(windows))]
    {
        WifiConnectivity::Unknown(WifiUnknownReason::Unsupported)
    }
}

// Type-check the Win32 adapter in host tests without invoking or linking it.
#[cfg(all(test, not(windows)))]
const _: fn() -> WifiConnectivity = native::poll;

#[cfg(any(windows, test))]
mod native {
    use super::{WifiConnectivity, WifiUnknownReason};
    use std::mem::{offset_of, size_of};
    use std::ptr::{NonNull, null, null_mut};
    use windows_sys::Win32::{
        Foundation::{ERROR_SUCCESS, HANDLE},
        NetworkManagement::WiFi::{
            WLAN_API_VERSION_2_0, WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WlanCloseHandle,
            WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, wlan_interface_state_connected,
            wlan_interface_state_disconnected,
        },
    };

    pub(super) fn poll() -> WifiConnectivity {
        let mut handle = null_mut();
        let mut version = 0;
        // SAFETY: The reserved pointer is null and both output slots are writable.
        let status =
            unsafe { WlanOpenHandle(WLAN_API_VERSION_2_0, null(), &mut version, &mut handle) };
        if status != ERROR_SUCCESS || handle.is_null() {
            return WifiConnectivity::Unknown(WifiUnknownReason::ApiFailure);
        }

        let connectivity = poll_interfaces(handle);
        // SAFETY: WlanOpenHandle returned this live handle. No calls use it after this.
        unsafe { WlanCloseHandle(handle, null()) };
        connectivity
    }

    fn poll_interfaces(handle: HANDLE) -> WifiConnectivity {
        let mut list = null_mut();
        // SAFETY: The caller owns a live WLAN handle and the output slot is writable.
        let status = unsafe { WlanEnumInterfaces(handle, null(), &mut list) };
        let Some(list) = NonNull::new(list).filter(|_| status == ERROR_SUCCESS) else {
            return WifiConnectivity::Unknown(WifiUnknownReason::ApiFailure);
        };

        // SAFETY: On success Windows owns the layout and provides the count and entries.
        let connectivity = unsafe { classify(list) };
        // SAFETY: This is the successful call's allocation, which is no longer used.
        unsafe { WlanFreeMemory(list.as_ptr().cast()) };
        connectivity
    }

    // `list` must point to the header and trailing entries returned by WlanEnumInterfaces.
    unsafe fn classify(list: NonNull<WLAN_INTERFACE_INFO_LIST>) -> WifiConnectivity {
        const ENTRIES_OFFSET: usize = offset_of!(WLAN_INTERFACE_INFO_LIST, InterfaceInfo);
        let list = list.as_ptr();
        // SAFETY: Even an empty list has a count. No reference to the whole list is formed.
        let count = unsafe { (*list).dwNumberOfItems } as usize;
        if count > (isize::MAX as usize - ENTRIES_OFFSET) / size_of::<WLAN_INTERFACE_INFO>() {
            return WifiConnectivity::Unknown(WifiUnknownReason::ApiFailure);
        }

        let mut result = WifiConnectivity::NotConnected;
        for index in 0..count {
            // SAFETY: The API provides `count` trailing entries. Read only the state field.
            let state = unsafe {
                let first = list
                    .cast::<u8>()
                    .add(ENTRIES_OFFSET)
                    .cast::<WLAN_INTERFACE_INFO>();
                (*first.add(index)).isState
            };
            if state == wlan_interface_state_connected {
                return WifiConnectivity::Connected;
            }
            if state != wlan_interface_state_disconnected {
                result = WifiConnectivity::Unknown(WifiUnknownReason::IndeterminateState);
            }
        }
        result
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::NetworkManagement::WiFi::{
            WLAN_INTERFACE_STATE, wlan_interface_state_associating, wlan_interface_state_not_ready,
        };

        fn classify_states<const N: usize>(states: [WLAN_INTERFACE_STATE; N]) -> WifiConnectivity {
            #[repr(C)]
            struct List<const N: usize> {
                count: u32,
                index: u32,
                entries: [WLAN_INTERFACE_INFO; N],
            }
            let mut list = List {
                count: N.try_into().unwrap(),
                index: 0,
                entries: states.map(|state| WLAN_INTERFACE_INFO {
                    isState: state,
                    ..Default::default()
                }),
            };
            // SAFETY: This test allocation has the WLAN header followed by exactly N entries.
            unsafe { classify(NonNull::from(&mut list).cast()) }
        }

        #[test]
        fn only_empty_or_disconnected_lists_are_not_connected() {
            assert_eq!(classify_states([]), WifiConnectivity::NotConnected);
            assert_eq!(
                classify_states([wlan_interface_state_disconnected; 2]),
                WifiConnectivity::NotConnected
            );
            for state in [
                wlan_interface_state_associating,
                wlan_interface_state_not_ready,
                i32::MAX,
            ] {
                assert_eq!(
                    classify_states([state, wlan_interface_state_disconnected]),
                    WifiConnectivity::Unknown(WifiUnknownReason::IndeterminateState)
                );
            }
        }

        #[test]
        fn one_connected_interface_is_enough() {
            assert_eq!(
                classify_states([
                    wlan_interface_state_associating,
                    wlan_interface_state_connected
                ]),
                WifiConnectivity::Connected
            );
        }
    }
}

#[cfg(all(test, not(windows)))]
#[test]
fn non_windows_wifi_is_unsupported() {
    assert_eq!(
        poll_wifi_connectivity(),
        WifiConnectivity::Unknown(WifiUnknownReason::Unsupported)
    );
    assert_eq!(WifiUnknownReason::Unsupported.as_str(), "unsupported");
}
