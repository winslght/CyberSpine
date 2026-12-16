"""CyberSpine foreground perception example. Python 3 standard library only."""
import ctypes
import json
import ntpath
import sys
import time

PLUGIN_ID = "foreground-perception"
PROTOCOL = 2
FRAME_LIMIT = 4096


def windows_reader():
    from ctypes import wintypes

    user = ctypes.WinDLL("user32", use_last_error=True)
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    foreground = user.GetForegroundWindow
    foreground.restype = wintypes.HWND
    window_pid = user.GetWindowThreadProcessId
    window_pid.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    window_pid.restype = wintypes.DWORD
    open_process = kernel.OpenProcess
    open_process.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    open_process.restype = wintypes.HANDLE
    image_name = kernel.QueryFullProcessImageNameW
    image_name.argtypes = [
        wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD),
    ]
    image_name.restype = wintypes.BOOL
    close_handle = kernel.CloseHandle
    close_handle.argtypes = [wintypes.HANDLE]
    close_handle.restype = wintypes.BOOL

    def read_app():
        hwnd = foreground()
        pid = wintypes.DWORD()
        if not hwnd or not window_pid(hwnd, ctypes.byref(pid)) or not pid.value:
            return None
        process = open_process(0x1000, False, pid.value)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not process:
            return None
        try:
            size = wintypes.DWORD(32768)
            image = ctypes.create_unicode_buffer(size.value)
            if not image_name(process, 0, image, ctypes.byref(size)):
                return None
        finally:
            close_handle(process)
        if foreground() != hwnd or not window_pid(hwnd, ctypes.byref(pid_after := wintypes.DWORD())):
            return None
        if pid_after.value != pid.value:
            return None
        app = ntpath.basename(image.value)
        if (len(app.encode("utf-8")) > 128 or not app.lower().endswith(".exe")
                or len(app) <= 4 or app != app.strip()
                or any(ord(c) < 32 or 127 <= ord(c) <= 159 or c in '\\/:<>"|?*' for c in app)):
            return None
        return app

    return read_app


def run():
    generation = None
    last_host_sequence = 0
    sequence = 0
    enabled = resumed = False
    read_app = None

    def send(priority, kind, **payload):
        nonlocal sequence
        sequence += 1
        frame = {
            "protocol": PROTOCOL,
            "plugin_id": PLUGIN_ID,
            "generation": generation,
            "sequence": sequence,
            "priority": priority,
            "unix_ms": time.time_ns() // 1_000_000,
            "body": {"kind": kind, **payload},
        }
        line = json.dumps(frame, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        sys.stdout.buffer.write(line + b"\n")
        sys.stdout.buffer.flush()

    while line := sys.stdin.buffer.readline(FRAME_LIMIT + 1):
        if len(line) > FRAME_LIMIT or not line.endswith(b"\n"):
            return 2
        frame = json.loads(line.decode("utf-8"))
        if (frame["protocol"] != PROTOCOL or frame["plugin_id"] != PLUGIN_ID
                or frame["priority"] != "control" or frame["sequence"] <= last_host_sequence
                or frame["generation"] <= 0):
            return 2
        last_host_sequence = frame["sequence"]
        body = frame["body"]
        kind = body["kind"]
        if generation is None:
            if kind != "hello":
                return 2
            generation = frame["generation"]
            send("control", "hello", supported_versions=[PROTOCOL])
            if PROTOCOL not in body["supported_versions"]:
                return 0
            if sys.platform != "win32":
                send("normal", "error", code="unsupported_platform")
                # Remain available to finish the supervised shutdown.
            else:
                read_app = windows_reader()
            continue
        if frame["generation"] != generation:
            return 2
        if kind == "set_enabled":
            enabled = body["enabled"]
            if not enabled:
                resumed = False
        elif kind == "pause":
            resumed = False
        elif kind == "resume":
            resumed = enabled
        elif kind == "ping":
            send("control", "pong")
        elif kind == "shutdown":
            return 0
        elif kind == "sample" and enabled and resumed and read_app is not None:
            app = read_app()
            if app:
                send("normal", "perception", app=app)
            else:
                send("urgent", "reflex_unavailable")
        else:
            return 2
    return 0


if __name__ == "__main__":
    try:
        sys.exit(run())
    except (OSError, ValueError, KeyError, TypeError):
        sys.stderr.write("Foreground plugin could not complete the request.\n")
        sys.exit(2)
