//! Services other than the current one: older, newer, and broken. What the real
//! one does is tested in pitchfork's own `tests/test_client.rs`.
#![cfg(unix)]

use pitchfork_client::{Amount, Client, Error, Reason, Request, Scope, State};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// Answers each request with what `answer` returns, a message per item. `null`
/// hangs up.
struct Fake {
    dir: tempfile::TempDir,
    asked: Receiver<Value>,
}

impl Fake {
    fn new(mut answer: impl FnMut(&Value) -> Vec<Value> + Send + 'static) -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let listener = UnixListener::bind(dir.path().join("budget.sock")).unwrap();
        let (tell, asked) = channel();
        std::thread::spawn(move || {
            // Kept, so that they hang up only when told to.
            let mut open: Vec<UnixStream> = Vec::new();
            for stream in listener.incoming() {
                let stream = stream.unwrap();
                let mut out = stream.try_clone().unwrap();
                let mut hung_up = false;
                for line in BufReader::new(&stream).lines().map_while(Result::ok) {
                    let request: Value = serde_json::from_str(&line).unwrap();
                    let _ = tell.send(request.clone());
                    let messages = answer(&request);
                    hung_up = messages.contains(&Value::Null);
                    for mut message in messages.into_iter().filter(|m| !m.is_null()) {
                        if message.get("event").is_none() && message.get("id").is_none() {
                            message["id"] = request["id"].clone();
                        }
                        let _ = writeln!(out, "{message}");
                    }
                    if hung_up || request["op"] == "reserve" {
                        break;
                    }
                }
                if !hung_up {
                    open.push(stream);
                }
            }
        });
        Self { dir, asked }
    }

    fn connect(&self) -> Result<Client, Error> {
        Client::builder()
            .socket(self.dir.path().join("budget.sock"))
            .timeout(Duration::from_millis(500))
            .connect()
    }
}

fn hello(request: &Value, features: &[&str]) -> Option<Vec<Value>> {
    (request["op"] == "hello")
        .then(|| vec![json!({"ok": {"protocol": 1, "version": "2.99.0", "features": features}})])
}

const ALL: &[&str] = &["reserve", "claim", "release", "snapshot"];

fn request() -> Request {
    Request::new("test", Amount::new(1.0, 0))
}

#[test]
fn nothing_there_is_not_running() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("budget.sock");
    let connect = || Client::builder().socket(&socket).connect().unwrap_err();
    assert!(matches!(connect(), Error::NotRunning));
    // Left by a service that was killed.
    drop(UnixListener::bind(&socket).unwrap());
    assert!(matches!(connect(), Error::NotRunning));
}

/// An operation the service lacks fails before anything is sent for it, and
/// what it does have works.
#[test]
fn an_older_service_with_fewer_operations() {
    let service = Fake::new(|r| {
        hello(r, &["snapshot"]).unwrap_or_else(|| vec![json!({"ok": {"used": {"cpu": 1.5}}})])
    });
    let client = service.connect().unwrap();
    assert!(!client.server().supports("reserve"));
    let refused = client.reserve(&request()).unwrap_err();
    assert!(matches!(refused, Error::Unsupported(_)), "{refused:?}");
    let refused = client.release(request().id()).unwrap_err();
    assert!(matches!(refused, Error::Unsupported(_)), "{refused:?}");
    // Fields it does not send are left at nothing.
    let snapshot = client.snapshot().unwrap();
    assert_eq!((snapshot.used.cpu, snapshot.used.memory), (1.5, 0));
    assert!(snapshot.granted.is_empty() && snapshot.budget.cpu.is_none());

    let ops: Vec<Value> = service.asked.try_iter().map(|r| r["op"].clone()).collect();
    assert_eq!(ops, ["hello", "hello", "hello", "hello", "snapshot"]);
}

/// All that a newer service can add without raising the protocol's version.
#[test]
fn a_newer_service_that_says_more() {
    let service = Fake::new(|r| match r["op"].as_str().unwrap() {
        "hello" => vec![json!({"ok": {
            "protocol": 1, "version": "3.0.0", "scope": "galaxy", "build": {"os": "x"},
            "features": ["reserve", "claim", "release", "snapshot", "resize"],
        }})],
        "reserve" => {
            let lease = |more: Value| {
                let mut status = json!({"lease": r["lease"], "cpu": 1.0, "gpu": 2});
                status
                    .as_object_mut()
                    .unwrap()
                    .extend(more.as_object().unwrap().clone());
                status
            };
            vec![
                json!({"event": "maintenance", "at": 5}),
                json!({"ok": lease(json!({"state": "waiting", "ahead": 2, "reason": "weather"}))}),
                json!({"event": "budget", "cpu": 5}),
                lease(json!({"event": "lease", "state": "suspended", "ahead": 1})),
                lease(json!({"event": "lease", "state": "granted", "until": 9})),
            ]
        }
        _ => vec![json!({"error": {"code": "on_strike", "message": "not today", "hint": 1}})],
    });
    let client = service.connect().unwrap();
    assert_eq!(client.server().scope, Scope::Other);
    assert!(client.server().supports("resize"));
    let mut lease = client.reserve(&request()).unwrap();
    let State::Waiting(waiting) = lease.state() else {
        panic!("{lease:?}");
    };
    assert_eq!((waiting.ahead, waiting.reason), (2, Reason::Other));
    // A state it does not know is not taken for a grant, and a grant is one.
    while lease
        .wait(Duration::from_secs(5))
        .unwrap()
        .granted()
        .is_none()
    {}
    let refused = client.snapshot().unwrap_err();
    let Error::Refused { code, message, .. } = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(
        (code.as_str(), message.as_str()),
        ("on_strike", "not today")
    );
}

#[test]
fn a_service_with_another_protocol_is_incompatible() {
    type Answer = fn(&Value) -> Vec<Value>;
    let services: [Answer; 5] = [
        |_| vec![json!({"error": {"code": "incompatible", "message": "2 only"}})],
        |_| vec![json!({"ok": {"protocol": 2}})],
        |_| vec![json!({"ok": {}})],
        |_| vec![json!({"error": "what?"})],
        |_| vec![json!({})],
    ];
    for answer in services {
        let refused = Fake::new(answer).connect().unwrap_err();
        assert!(matches!(refused, Error::Incompatible(_)), "{refused:?}");
    }
    // Clients in a container with process IDs of its own.
    let service = Fake::new(|_| vec![json!({"error": {"code": "unsupported", "message": "x"}})]);
    assert!(matches!(service.connect(), Err(Error::Unsupported(_))));
    let service = Fake::new(|_| vec![json!({"id": null, "error": {"code": "too_many"}})]);
    assert!(matches!(service.connect(), Err(Error::TooMany(_))));
}

#[test]
fn something_else_at_the_socket_is_incompatible() {
    for text in ["HTTP/1.1 400 Bad Request\r\n\r\n", "[1]\n", "7\n"] {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let socket = dir.path().join("budget.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let other = std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            stream.write_all(text.as_bytes()).unwrap();
            stream
        });
        let refused = Client::builder().socket(&socket).connect().unwrap_err();
        assert!(matches!(refused, Error::Incompatible(_)), "{refused:?}");
        other.join().unwrap();
    }
}

#[test]
fn a_service_that_never_answers_times_out() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("budget.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    let start = Instant::now();
    let builder = Client::builder()
        .socket(&socket)
        .timeout(Duration::from_millis(200));
    assert!(matches!(builder.connect(), Err(Error::TimedOut)));
    assert!(start.elapsed() < Duration::from_secs(2));
}

/// Its answer to a request is lost. The library says that it may pass, and the
/// same request finds what became of it.
#[test]
fn a_service_that_hangs_up_halfway() {
    let mut first = true;
    let service = Fake::new(move |r| {
        hello(r, ALL).unwrap_or_else(|| {
            if std::mem::take(&mut first) {
                return vec![Value::Null];
            }
            vec![json!({"ok": {"lease": r["lease"], "state": "granted", "cpu": 1.0}})]
        })
    });
    let client = service.connect().unwrap();
    let request = request();
    let lost = client.reserve(&request).unwrap_err();
    assert!(matches!(lost, Error::Disconnected) && lost.is_temporary());
    let lease = client.reserve(&request).unwrap();
    assert_eq!(lease.id(), request.id());
    let ids: Vec<Value> = service
        .asked
        .try_iter()
        .filter(|r| r["op"] == "reserve")
        .map(|r| r["lease"].clone())
        .collect();
    assert_eq!(ids, [request.id().as_str(); 2]);
}

/// A program can have the signal at its default, which ends it.
#[test]
fn a_lost_connection_does_not_raise_sigpipe() {
    // SAFETY: restores the default action of a signal that no other test here
    // depends on.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let service = Fake::new(|r| {
        hello(r, ALL).unwrap_or_else(|| {
            let waiting = json!({"lease": r["lease"], "state": "waiting", "ahead": 1});
            vec![json!({"ok": waiting}), Value::Null]
        })
    });
    let mut lease = service.connect().unwrap().reserve(&request()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    // Writes to the connection that was hung up, and then tries another one.
    assert!(lease.withdraw().is_ok());
}

/// Reconnecting gets its tenth of a second, and not the client's whole timeout.
#[test]
fn a_short_wait_stays_short_while_the_service_is_stuck() {
    let mut greeted = false;
    let service = Fake::new(move |r| {
        if r["op"] == "reserve" {
            greeted = true;
            let waiting = json!({"lease": r["lease"], "state": "waiting", "ahead": 1});
            return vec![json!({"ok": waiting}), Value::Null];
        }
        // It is back, and says nothing.
        if greeted {
            return vec![];
        }
        hello(r, ALL).unwrap()
    });
    let mut client = Client::builder().socket(service.dir.path().join("budget.sock"));
    client = client.timeout(Duration::from_secs(20));
    let mut lease = client.connect().unwrap().reserve(&request()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    for wait in [Duration::ZERO, Duration::from_millis(1)] {
        let start = Instant::now();
        assert!(matches!(lease.wait(wait), Ok(State::Waiting(_))));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}

/// Connecting and asking take no longer than the timeout together.
#[test]
fn a_slow_service_gets_one_timeout_per_call() {
    let mut greeted = 0;
    let service = Fake::new(move |r| {
        if r["op"] == "hello" {
            greeted += 1;
            // Slow from the second connection on.
            if greeted > 1 {
                std::thread::sleep(Duration::from_millis(1200));
            }
            return hello(r, ALL).unwrap();
        }
        std::thread::sleep(Duration::from_millis(1200));
        vec![json!({"ok": {}})]
    });
    let client = Client::builder().socket(service.dir.path().join("budget.sock"));
    let client = client.timeout(Duration::from_secs(2)).connect().unwrap();
    // Each of the two answers would be in time by itself.
    assert!(matches!(client.snapshot(), Err(Error::TimedOut)));
}

/// Neither waiting for an answer nor looking for news goes on for as long as
/// other messages come in.
#[test]
fn a_service_that_never_stops_talking() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.sock");
    let listener = UnixListener::bind(&path).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            std::thread::spawn(move || {
                let mut stream = stream.unwrap();
                let lines = BufReader::new(stream.try_clone().unwrap()).lines();
                for line in lines.map_while(Result::ok) {
                    let request: Value = serde_json::from_str(&line).unwrap();
                    let answer = match request["op"].as_str().unwrap() {
                        "hello" => hello(&request, ALL).unwrap().remove(0)["ok"].take(),
                        "reserve" => json!({"lease": request["lease"], "state": "waiting"}),
                        _ => Value::Null,
                    };
                    if !answer.is_null() {
                        let id = &request["id"];
                        writeln!(stream, "{}", json!({"id": id, "ok": answer})).unwrap();
                    }
                    if request["op"] != "hello" {
                        break;
                    }
                }
                let chatter = "{\"event\":\"chatter\"}\n{\"id\":0,\"ok\":{}}\n".repeat(2000);
                while stream.write_all(chatter.as_bytes()).is_ok() {}
            });
        }
    });

    let (tell, done) = channel();
    std::thread::spawn(move || {
        let client = Client::builder().socket(path);
        let client = client.timeout(Duration::from_millis(500)).connect();
        let client = client.unwrap();
        tell.send(format!("{:?}", client.snapshot().unwrap_err()))
            .unwrap();
        let mut lease = client.reserve(&request()).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(matches!(lease.poll(), Ok(State::Waiting(_))));
        tell.send("polled".into()).unwrap();
    });
    for expected in ["TimedOut", "polled"] {
        let got = done.recv_timeout(Duration::from_secs(10));
        assert_eq!(got.as_deref(), Ok(expected));
    }
}

/// Only Linux waits there. Elsewhere a full queue is refused.
#[test]
#[cfg(target_os = "linux")]
fn signals_do_not_prolong_connecting() {
    use std::sync::atomic::{AtomicBool, Ordering};
    extern "C" fn nothing(_: libc::c_int) {}

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.sock");
    let listener = UnixListener::bind(&path).unwrap();
    // SAFETY: the descriptor is open. This makes room for one connection,
    // which is then taken.
    assert_eq!(0, unsafe {
        libc::listen(std::os::fd::AsRawFd::as_raw_fd(&listener), 0)
    });
    let _first = UnixStream::connect(&path).unwrap();

    // SAFETY: the handler does nothing, and without SA_RESTART the signal
    // interrupts what the thread is waiting for. The thread is this one, which
    // outlives the other.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = nothing as extern "C" fn(libc::c_int) as usize;
        assert_eq!(
            0,
            libc::sigaction(libc::SIGUSR1, &action, std::ptr::null_mut())
        );
    }
    let thread = unsafe { libc::pthread_self() } as usize;
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            // Ends by itself too, so that a failure does not hang.
            for _ in 0..100 {
                if done.load(Ordering::Relaxed) {
                    break;
                }
                unsafe { libc::pthread_kill(thread as libc::pthread_t, libc::SIGUSR1) };
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let start = Instant::now();
        let client = Client::builder().socket(&path);
        let result = client.timeout(Duration::from_millis(500)).connect();
        let took = start.elapsed();
        done.store(true, Ordering::Relaxed);
        assert!(matches!(result, Err(Error::TimedOut)), "{result:?}");
        assert!(took < Duration::from_secs(3), "{took:?}");
    });
}

/// What the service said when it was first released, recorded from it. The
/// other direction, those clients with the current service, is tested in
/// pitchfork's `tests/test_client.rs`.
#[test]
fn the_first_service() {
    let recorded = |name: &str| -> Vec<Value> {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/conversations");
        let text = std::fs::read_to_string(format!("{dir}/{name}.jsonl")).unwrap();
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let lines = [recorded("pitchfork-exec"), recorded("library-0.1")].concat();
    // Everything it said on the connection of each request, up to the next.
    let said = |op: &str, state: &str| -> Vec<Value> {
        let at = |i: usize| (&lines[i]["connection"], &lines[i]["client"]);
        (0..lines.len())
            .filter(|i| at(*i).1["op"] == op)
            .map(|i| {
                let connection = at(i).0;
                let said = lines[i + 1..]
                    .iter()
                    .filter(|l| l["connection"] == *connection);
                said.map_while(|l| l.get("service").cloned())
                    .collect::<Vec<_>>()
            })
            .find(|said| state.is_empty() || said[0]["ok"]["state"] == state)
            .unwrap_or_else(|| panic!("no {op} {state}"))
    };
    let news = lines
        .iter()
        .find(|l| l["service"]["event"] == "lease")
        .unwrap()["service"]
        .clone();
    let replies = [
        said("hello", ""),
        said("reserve", "waiting"),
        said("claim", "granted"),
        said("release", ""),
        said("snapshot", ""),
    ];
    let [hello, reserve, claim, release, snapshot] = replies;
    let service = Fake::new(move |r| {
        let mut messages = match r["op"].as_str().unwrap() {
            "hello" => hello[..1].to_vec(),
            "reserve" => vec![reserve[0].clone(), news.clone()],
            "claim" => claim[..1].to_vec(),
            "release" => release[..1].to_vec(),
            "snapshot" => snapshot[..1].to_vec(),
            other => panic!("{other}"),
        };
        for message in &mut messages {
            if message.get("event").is_some() {
                message["lease"] = r["lease"].clone();
            } else {
                message["id"] = r["id"].clone();
                if message["ok"].get("lease").is_some() {
                    message["ok"]["lease"] = r["lease"].clone();
                }
            }
        }
        messages
    });
    let client = service.connect().unwrap();
    assert_eq!(client.server().scope, Scope::Machine);
    let mut lease = client.reserve(&request()).unwrap();
    let State::Waiting(waiting) = lease.state() else {
        panic!("{lease:?}");
    };
    assert_eq!((waiting.ahead, waiting.reason), (0, Reason::AccountLimit));
    let granted = lease.wait(Duration::from_secs(5)).unwrap().granted();
    assert_eq!(granted, Some(Amount::new(2.0, 0)));
    let claimed = client.claim(lease.id()).unwrap().state().granted();
    assert_eq!(claimed, Some(Amount::new(3.0, 1_000_000_000)));
    let seen = client.snapshot().unwrap();
    assert_eq!(seen.budget.memory, Some(8_000_000_000));
    assert_eq!(seen.measured.unwrap().cpu, 24.5);
    assert_eq!((seen.granted.len(), seen.waiting.len()), (1, 2));
    assert_eq!(seen.granted[0].account, "ci");
    assert_eq!(seen.granted[0].granted_at, Some(1798513331));
    lease.release().unwrap();
}
