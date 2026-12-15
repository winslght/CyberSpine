use super::*;
use std::{fs, path::PathBuf, thread, time::Instant};

const KEY: &str = "task152-synthetic-key-canary";
const PRIVATE_ACTIVITY: &str = "task282-private-activity-canary";

struct StubCurl<F>(F);

impl<F: FnMut() -> Command> Transport for StubCurl<F> {
    fn send(
        &mut self,
        request: &Request<'_>,
        remaining_ms: u64,
        cancel: &Cancellation,
    ) -> Result<Response, TransportError> {
        assert!(!format!("{request:?} {request:#?} {CurlTransport:?}").contains(KEY));
        send_with(request, remaining_ms, cancel, || Ok((self.0)()))
    }
}

fn script(source: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.env_clear().args(["-c", source, "fake-curl"]);
    command
}

#[test]
fn curl_uses_stdin_for_auth_and_fails_closed_on_bad_replies() {
    // An inherited curl stderr would bypass Rust's test output capture.
    // Capture the OS streams from this fixture as the tray does for the resident.
    const CHILD: &str = "CYBERSPINE_TEST_CAPTURE_CURL_LOG";
    if env::var_os(CHILD).is_none() {
        let test = concat!(
            module_path!(),
            "::curl_uses_stdin_for_auth_and_fails_closed_on_bad_replies"
        );
        let (_, test) = test.split_once("::").unwrap();
        let output = Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, "1")
            .env_remove(API_KEY_ENV)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success() && stdout.contains("1 passed"));
        assert!(
            !stdout.contains(KEY) && !stderr.contains(KEY),
            "curl credential reached the resident output"
        );
        assert!(
            !stdout.contains(PRIVATE_ACTIVITY) && !stderr.contains(PRIVATE_ACTIVITY),
            "curl activity detail reached the resident output"
        );
        return;
    }

    let fixture = Fixture::new("replies");
    let stub = fixture.0.join("curl.sh");
    fs::write(
        &stub,
        r#"
        [ "$1" = --disable ] || exit 91
        last= config= url= authorization= data=
        for arg do
            case "$arg" in
                *"$EXPECTED_KEY"*|*Authorization*|*Bearer*) exit 92 ;;
            esac
            [ "$last" != --config ] || config=$arg
            last=$arg
        done
        [ "$config" = - ] || exit 93
        while IFS= read -r line; do
            case "$line" in
                'url = "https://api.deepseek.com/chat/completions"') url=ok ;;
                "header = \"Authorization: Bearer $EXPECTED_KEY\"") authorization=ok ;;
                'data-binary = '*) data=ok ;;
            esac
        done
        [ "$url:$authorization:$data" = ok:ok:ok ] || exit 94
        printf '%s\n' "$EXPECTED_KEY" "$PRIVATE_ACTIVITY" >&2
        printf '%s\n{"http_code":%s,"content_type":"application/json"}\n' "$BODY" "$STATUS"
        exit "$EXIT"
        "#,
    )
    .unwrap();
    let brief = brief();
    let valid = completion().to_string();
    let malformed = format!("{{\"content\":\"{KEY} {PRIVATE_ACTIVITY}\"");
    for (status, exit, body, expected) in [
        (201, "0", valid.as_str(), Ok(())),
        (302, "0", valid.as_str(), Err(Error::HttpStatus)),
        (500, "22", KEY, Err(Error::HttpStatus)),
        (200, "0", malformed.as_str(), Err(Error::InvalidEnvelope)),
    ] {
        let (result, reviewed, audits) = call(
            &brief,
            0,
            Some(KEY),
            StubCurl(|| {
                let mut command = Command::new("/bin/sh");
                command
                    .env_clear()
                    .arg(&stub)
                    .env("EXPECTED_KEY", KEY)
                    .env("PRIVATE_ACTIVITY", PRIVATE_ACTIVITY)
                    .env("BODY", body)
                    .env("STATUS", status.to_string())
                    .env("EXIT", exit);
                command
            }),
        );
        assert!(!format!("{result:?} {audits:?}").contains(KEY));
        assert_eq!(reviewed, [shape_brief(&brief, 0).unwrap()]);
        match expected {
            Ok(()) => {
                assert_eq!(
                    result,
                    parse_brief(valid.as_bytes(), &brief).map(Outcome::Plan)
                );
                assert_eq!(audits, [DispatchAudit::ResponseReceived(0)]);
            }
            Err(kind) => {
                assert_eq!(result, Err(kind));
                assert_eq!(audits, [DispatchAudit::BriefFailed { at: 0, kind }]);
            }
        }
    }
}

#[test]
fn missing_curl_is_unavailable() {
    let fixture = Fixture::new("missing");
    let (result, _, audits) = call(
        &brief(),
        0,
        Some(KEY),
        StubCurl(|| Command::new(fixture.0.join("missing-curl"))),
    );
    assert_eq!(result, Err(Error::Unavailable));
    assert_eq!(
        audits,
        [DispatchAudit::BriefFailed {
            at: 0,
            kind: Error::Unavailable
        }]
    );
    assert!(!format!("{result:?} {audits:?}").contains(KEY));
}

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let path =
            env::temp_dir().join(format!("cyberspine-task152-{}-{name}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn timeout_and_cancellation_kill_and_reap_curl() {
    for (name, budget, expected) in [
        ("timeout", 1_000, Error::Timeout),
        ("cancel", 5_000, Error::Cancelled),
    ] {
        let fixture = Fixture::new(name);
        let pid_file = fixture.0.join("pid");
        let cancel = Cancellation::default();
        let start = Instant::now();
        let result = thread::scope(|scope| {
            if expected == Error::Cancelled {
                scope.spawn(|| {
                    while !pid_file.exists() && start.elapsed() < Duration::from_secs(2) {
                        thread::sleep(Duration::from_millis(5));
                    }
                    cancel.cancel();
                });
            }
            send_with(&Request::new(b"{}", KEY), budget, &cancel, || {
                let mut command = script(
                    r#"printf '%s\n' "$$" > "$PID_FILE.tmp" && /bin/mv "$PID_FILE.tmp" "$PID_FILE" && exec /bin/sleep 30"#,
                );
                command.env("PID_FILE", &pid_file);
                Ok(command)
            })
        });
        assert_eq!(result.err().map(Error::from), Some(expected));
        assert!(start.elapsed() < Duration::from_secs(3));
        let pid = fs::read_to_string(pid_file).unwrap();
        let mut probe = script("kill -0 \"$1\" 2>/dev/null");
        assert!(!probe.arg(pid.trim()).status().unwrap().success());
    }
}
