//! The `pitchfork-client` library against the budget service of this version.
#![cfg(any(target_os = "linux", target_os = "macos"))]

mod budget_service;

use budget_service::Service;
use pitchfork_client::{Amount, Client, Error, Holder, Lease, Reason, Request, Scope, State};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const SHORT: Duration = Duration::from_millis(200);
const LONG: Duration = Duration::from_secs(10);

fn client(service: &Service) -> Client {
    Client::builder()
        .socket(service.path().join("budget.sock"))
        .timeout(Duration::from_secs(1))
        .connect()
        .unwrap()
}

fn cores(cpu: f64) -> Request {
    Request::new("test", Amount::new(cpu, 0))
}

fn used(client: &Client) -> f64 {
    client.snapshot().unwrap().used.cpu
}

fn waiting(state: State) -> (usize, Reason) {
    match state {
        State::Waiting(waiting) => (waiting.ahead, waiting.reason),
        other => panic!("{other:?}"),
    }
}

/// Wait through changes of its place in line.
fn wait_until_granted(lease: &mut Lease) -> Amount {
    let start = Instant::now();
    loop {
        if let Some(amount) = lease.wait(LONG).unwrap().granted() {
            return amount;
        }
        assert!(start.elapsed() < LONG, "not granted");
    }
}

fn sleeper() -> Child {
    Command::new("sleep").arg("120").spawn().unwrap()
}

#[test]
fn a_share_is_given_back_while_its_holder_runs() {
    let service = Service::start("cpu = 4\nmemory = \"8GB\"\naccount_share = 100");
    let client = client(&service);
    assert_eq!(client.server().scope, Scope::Machine);
    assert_eq!(client.server().version, env!("CARGO_PKG_VERSION"));
    assert!(client.server().supports("reserve"));

    let request = Request::new("a build", Amount::new(2.5, 1_000_000_000));
    let mut lease = client.reserve(&request).unwrap();
    let granted = Amount::new(2.5, 1_000_000_000);
    assert_eq!(lease.state(), State::Granted(granted));
    assert_eq!(lease.wait(Duration::ZERO).unwrap(), State::Granted(granted));

    let snapshot = client.snapshot().unwrap();
    assert_eq!(snapshot.budget.cpu, Some(4.0));
    assert_eq!(snapshot.budget.memory, Some(8_000_000_000));
    assert_eq!(snapshot.used, granted);
    let [entry] = &snapshot.granted[..] else {
        panic!("{snapshot:?}");
    };
    assert_eq!(entry.label.as_deref(), Some("a build"));
    assert_eq!(entry.pid, Some(std::process::id()));
    assert_eq!(entry.lease.as_ref(), Some(request.id()));

    lease.release().unwrap();
    assert_eq!(used(&client), 0.0);
    lease.release().unwrap();
    client.release(request.id()).unwrap();
    assert!(matches!(lease.wait(SHORT), Err(Error::LeaseLost)));
}

#[test]
fn more_than_the_budget_is_reduced_to_what_is_allowed() {
    let service = Service::start("cpu = 4\naccount_share = 75");
    let client = client(&service);
    let lease = client.reserve(&cores(100.0)).unwrap();
    assert_eq!(lease.state().granted().unwrap().cpu, 3.0);
    assert_eq!(client.snapshot().unwrap().account_limit.cpu, Some(3.0));

    for cpu in [-3.0, 0.0] {
        let refused = client.reserve(&cores(cpu)).unwrap_err();
        assert!(matches!(refused, Error::InvalidRequest(_)), "{refused:?}");
    }
    // JSON has no such number.
    assert!(client.reserve(&cores(f64::NAN)).is_err());
    assert_eq!(used(&client), 3.0);
}

#[test]
fn a_lease_waits_with_a_timeout_or_a_handle() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let client = client(&service);
    let mut first = client.reserve(&cores(4.0)).unwrap();
    let mut second = client.reserve(&cores(4.0)).unwrap();
    let mut third = client.reserve(&cores(1.0)).unwrap();
    assert_eq!(waiting(second.state()).0, 0);
    assert_eq!(waiting(third.state()), (1, Reason::Turn));

    let start = Instant::now();
    assert_eq!(waiting(third.wait(SHORT).unwrap()).0, 1);
    assert!((SHORT..SHORT * 5).contains(&start.elapsed()));

    let readable = |lease: &Lease, time: libc::c_int| {
        let mut poll = libc::pollfd {
            fd: lease.as_fd().expect("a handle").as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid entry, whose descriptor `lease` keeps open.
        unsafe { libc::poll(&mut poll, 1, time) == 1 }
    };
    assert_eq!(waiting(second.poll().unwrap()).0, 0);
    assert!(!readable(&second, 0));
    first.release().unwrap();
    assert!(readable(&second, 5000));
    assert_eq!(second.poll().unwrap().granted().unwrap().cpu, 4.0);
    assert!(second.as_fd().is_none());

    // It returns for a change of place as well.
    assert_eq!(waiting(third.wait(LONG).unwrap()).0, 0);
    second.release().unwrap();
    assert_eq!(wait_until_granted(&mut third).cpu, 1.0);
}

#[test]
fn withdrawing_leaves_nothing_held() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let client = client(&service);
    let mut first = client.reserve(&cores(4.0)).unwrap();
    let mut second = client.reserve(&cores(4.0)).unwrap();
    second.withdraw().unwrap();
    second.withdraw().unwrap();
    assert!(client.snapshot().unwrap().waiting.is_empty());

    // Granted before it is withdrawn, and it does not know.
    let mut third = client.reserve(&cores(4.0)).unwrap();
    first.release().unwrap();
    std::thread::sleep(SHORT);
    assert!(third.state().granted().is_none());
    third.withdraw().unwrap();
    assert_eq!(used(&client), 0.0);
}

#[test]
fn leases_survive_a_killed_service() {
    let mut service = Service::start("cpu = 4\naccount_share = 100");
    let client = client(&service);
    let mut first = client.reserve(&cores(4.0)).unwrap();
    let mut second = client.reserve(&cores(3.0)).unwrap();
    let mut third = client.reserve(&cores(1.0)).unwrap();
    service.kill();
    assert!(matches!(third.poll(), Err(Error::Disconnected)));
    assert!(third.poll().unwrap_err().is_temporary());
    assert!(matches!(first.release(), Err(Error::NotRunning)));
    assert!(matches!(client.snapshot(), Err(Error::NotRunning)));

    // Away for longer than the client's timeout.
    let start = Instant::now();
    assert!(matches!(second.wait(LONG), Err(Error::NotRunning)));
    assert!(start.elapsed() < Duration::from_secs(3));
    // And for less than that, in short waits.
    assert!(second.wait(SHORT).unwrap().granted().is_none());

    service.run();
    assert_eq!(waiting(third.reconnect().unwrap()).0, 1);
    assert_eq!(waiting(second.wait(SHORT).unwrap()).0, 0);
    assert_eq!(first.reconnect().unwrap().granted().unwrap().cpu, 4.0);
    first.release().unwrap();
    assert_eq!(wait_until_granted(&mut second).cpu, 3.0);
    assert_eq!(wait_until_granted(&mut third).cpu, 1.0);

    // Known to the service only by its ID, as in another process.
    let mut found = client.claim(second.id()).unwrap();
    assert_eq!(found.state(), second.state());
    found.release().unwrap();
    assert!(matches!(second.reconnect(), Err(Error::LeaseLost)));
    assert!(matches!(client.claim(second.id()), Err(Error::LeaseLost)));
}

#[test]
fn a_restart_goes_unnoticed_while_waiting() {
    let mut service = Service::start("cpu = 4\naccount_share = 100");
    let client = client(&service);
    let mut first = client.reserve(&cores(4.0)).unwrap();
    let mut second = client.reserve(&cores(4.0)).unwrap();
    let waits = std::thread::spawn(move || wait_until_granted(&mut second).cpu);
    std::thread::sleep(SHORT);
    service.kill();
    std::thread::sleep(SHORT);
    service.run();
    first.release().unwrap();
    assert_eq!(waits.join().unwrap(), 4.0);
}

#[test]
fn a_share_ends_with_its_holder() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let client = client(&service);
    let mut process = sleeper();
    let holder = Holder::process(process.id()).unwrap();
    assert_eq!(holder.pid(), process.id());
    let mut first = client.reserve(&cores(4.0).holder(holder)).unwrap();
    let mut second = client.reserve(&cores(4.0)).unwrap();
    process.kill().unwrap();
    assert_eq!(wait_until_granted(&mut second).cpu, 4.0);
    assert!(matches!(first.reconnect(), Err(Error::LeaseLost)));
    first.release().unwrap();
    process.wait().unwrap();

    let refused = Holder::process(process.id()).unwrap_err();
    assert!(matches!(refused, Error::InvalidHolder(_)));
    let refused = client.reserve(&cores(1.0).holder(holder)).unwrap_err();
    assert!(matches!(refused, Error::InvalidHolder(_)), "{refused:?}");
}

#[test]
fn too_many_requests_have_an_error_of_their_own() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let client = client(&service);
    let mut first = client.reserve(&cores(4.0)).unwrap();
    let mut others: Vec<Lease> = (0..64)
        .map(|_| client.reserve(&cores(4.0)).unwrap())
        .collect();
    let request = cores(4.0);
    let refused = client.reserve(&request).unwrap_err();
    assert!(matches!(refused, Error::TooMany(_)), "{refused:?}");
    assert!(!refused.is_temporary());
    assert!(matches!(client.claim(request.id()), Err(Error::LeaseLost)));
    // The same request can be made again once there is room.
    others.pop().unwrap().withdraw().unwrap();
    assert!(client.reserve(&request).is_ok());
    first.release().unwrap();
}

#[test]
fn asking_twice_reserves_once() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let client = client(&service);
    let request = cores(2.0);
    // As if the first answer was lost.
    drop(client.reserve(&request).unwrap());
    let mut lease = client.reserve(&request).unwrap();
    assert_eq!(used(&client), 2.0);
    lease.release().unwrap();
    assert_eq!(used(&client), 0.0);
}

#[test]
fn a_service_that_hangs_is_noticed() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let client = client(&service);
    let mut first = client.reserve(&cores(4.0)).unwrap();
    let mut second = client.reserve(&cores(4.0)).unwrap();
    // Silence alone is fine.
    assert!(second.wait(LONG / 2).unwrap().granted().is_none());

    let signal = |signal: &str| {
        let pid = service.process.as_ref().unwrap().id().to_string();
        assert!(
            Command::new("kill")
                .args([signal, &pid])
                .status()
                .unwrap()
                .success()
        );
    };
    signal("-STOP");
    let start = Instant::now();
    assert!(matches!(second.wait(LONG), Err(Error::TimedOut)));
    assert!(start.elapsed() < Duration::from_secs(5));
    let start = Instant::now();
    assert!(matches!(client.reserve(&cores(1.0)), Err(Error::TimedOut)));
    assert!(matches!(first.release(), Err(Error::TimedOut)));
    assert!(start.elapsed() < Duration::from_secs(5));
    signal("-CONT");
    first.release().unwrap();
    assert_eq!(wait_until_granted(&mut second).cpu, 4.0);
}

#[test]
fn a_long_label_is_cut() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let client = client(&service);
    let label = "ü".repeat(100_000);
    let request = Request::new(label.clone(), Amount::new(1.0, 0));
    let _lease = client.reserve(&request).unwrap();
    let kept = client.snapshot().unwrap().granted[0].label.clone().unwrap();
    assert!(!kept.is_empty() && kept.len() <= 256 && label.starts_with(&kept));
}

#[test]
fn an_account_that_may_not_connect_is_told_so() {
    use std::os::unix::fs::PermissionsExt;
    let service = Service::start("cpu = 4");
    let socket = service.path().join("budget.sock");
    std::fs::set_permissions(&socket, PermissionsExt::from_mode(0o000)).unwrap();
    let result = Client::builder().socket(&socket).connect();
    // Root may do anything.
    // SAFETY: only reads who this process is.
    if unsafe { libc::geteuid() } != 0 {
        assert!(matches!(result, Err(Error::NotPermitted)), "{result:?}");
    }
}

/// The clients of the first release with a budget service, recorded with it:
/// `pitchfork exec` with `pitchfork resources`, and this library's version 0.1.
/// They must get at least what they got then. When one of these fails, the
/// service breaks programs that are in use.
#[test]
fn the_first_clients() {
    for name in ["pitchfork-exec", "library-0.1"] {
        let service = Service::start("cpu = 4\nmemory = \"8GB\"");
        let path = format!(
            "{}/crates/pitchfork-client/tests/conversations/{name}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let mut connections = HashMap::new();
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let mut line: Value = serde_json::from_str(line).unwrap();
            let connection = connections
                .entry(line["connection"].as_u64())
                .or_insert_with(|| {
                    let stream = UnixStream::connect(service.path().join("budget.sock")).unwrap();
                    stream.set_read_timeout(Some(LONG)).unwrap();
                    BufReader::new(stream)
                });
            if let Some(request) = line.get_mut("client") {
                // The processes of then are gone.
                if request.get("pid").is_some() {
                    request["pid"] = json!(std::process::id());
                }
                request.as_object_mut().unwrap().remove("start");
                writeln!(connection.get_mut(), "{request}").unwrap();
            } else {
                let mut answer = String::new();
                connection.read_line(&mut answer).unwrap();
                let answer: Value = serde_json::from_str(&answer).unwrap();
                if let Err(e) = covers(&line["service"], &answer, "") {
                    panic!("{name}: {e}\nthen: {}\nnow:  {answer}", line["service"]);
                }
            }
        }
    }
}

/// Whether `now` has all of `then`: the same fields and values, except for
/// those that differ from run to run, whose type must be the same.
fn covers(then: &Value, now: &Value, at: &str) -> Result<(), String> {
    const VARIES: &[&str] = &[
        "pid",
        "since",
        "granted_at",
        "measured",
        "account",
        "version",
        "released",
    ];
    let field = at.rsplit('.').next().unwrap();
    match (then, now) {
        (Value::Object(then), Value::Object(now)) if field != "measured" => {
            for (key, value) in then {
                let at = format!("{at}.{key}");
                covers(value, now.get(key).unwrap_or(&Value::Null), &at)?;
            }
            Ok(())
        }
        (Value::Array(then), Value::Array(now)) if field == "features" => {
            let missing = then.iter().find(|f| !now.contains(f));
            missing.map_or(Ok(()), |f| Err(format!("{at} lacks {f}")))
        }
        (Value::Array(then), Value::Array(now)) if then.len() == now.len() => then
            .iter()
            .zip(now)
            .try_for_each(|(then, now)| covers(then, now, at)),
        // Measured a moment after the start.
        (Value::Object(_), Value::Null) if field == "measured" => Ok(()),
        _ if VARIES.contains(&field) => {
            if std::mem::discriminant(then) == std::mem::discriminant(now) {
                Ok(())
            } else {
                Err(format!("{at} is {now}, not like {then}"))
            }
        }
        _ if then == now => Ok(()),
        _ => Err(format!("{at} is {now} and was {then}")),
    }
}
