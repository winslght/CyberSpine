pub(crate) fn is_own_screen_app(basename: &str) -> bool {
    [
        "CyberSpine.exe",
        "CyberSpineResident.exe",
        "cyberspine-ui-preview.exe",
        "cyberspine-ui-win.exe",
    ]
    .iter()
    .any(|own| basename.eq_ignore_ascii_case(own))
}

#[cfg(test)]
mod tests {
    use super::is_own_screen_app;

    #[test]
    fn excludes_current_and_legacy_cyberspine_process_names() {
        for name in [
            "CyberSpine.exe",
            "CYBERSPINE.EXE",
            "CyberSpineResident.exe",
            "cyberspine-ui-preview.exe",
            "cyberspine-ui-win.exe",
        ] {
            assert!(is_own_screen_app(name), "{name}");
        }
    }

    #[test]
    fn allows_other_process_names() {
        for name in ["notepad.exe", "CyberSpineHelper.exe", "CyberSpine.exe.bak"] {
            assert!(!is_own_screen_app(name), "{name}");
        }
    }
}
