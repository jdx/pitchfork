//! The budget service, run as it is installed except for its directory and
//! that it stays in the account of the tests.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Service {
    dir: tempfile::TempDir,
    process: Option<Child>,
}

impl Service {
    fn start(config: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("pf")
            .tempdir_in("/tmp")
            .unwrap();
        std::fs::write(dir.path().join("budget.toml"), config).unwrap();
        let mut service = Self { dir, process: None };
        service.run();
        service
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pitchfork"));
        command
            .args(["budget", "serve"])
            .env("PITCHFORK_BUDGET_DIR", self.dir.path())
            .stderr(Stdio::piped());
        command
    }

    fn run(&mut self) {
        let mut process = self.command().spawn().unwrap();
        let mut line = String::new();
        let mut log = BufReader::new(process.stderr.take().unwrap());
        while !line.contains("listening") {
            line.clear();
            assert_ne!(log.read_line(&mut line).unwrap(), 0, "it did not start");
        }
        std::thread::spawn(move || for _ in log.lines() {});
        self.process = Some(process);
    }

    fn kill(&mut self) {
        let mut process = self.process.take().unwrap();
        process.kill().unwrap();
        process.wait().unwrap();
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn client(&self) -> Client {
        let mut client = self.stranger();
        let hello = client.ask(json!({"op": "hello", "protocol": 1, "pid": std::process::id()}));
        assert_eq!(hello["ok"]["protocol"], 1);
        client
    }

    /// A client that has not said hello.
    fn stranger(&self) -> Client {
        let stream = UnixStream::connect(self.path().join("budget.sock")).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        Client {
            reader: BufReader::new(stream),
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if self.process.is_some() {
            self.kill();
        }
    }
}

struct Client {
    reader: BufReader<UnixStream>,
}

impl Client {
    fn send(&mut self, line: &str) {
        self.reader
            .get_mut()
            .write_all(format!("{line}\n").as_bytes())
            .unwrap();
    }

    /// The next message, or `None` once the service hangs up.
    fn read(&mut self) -> Option<Value> {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => None,
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => None,
            Ok(_) => Some(serde_json::from_str(&line).unwrap()),
            Err(e) => panic!("no message: {e}"),
        }
    }

    fn ask(&mut self, mut request: Value) -> Value {
        request["id"] = json!("q");
        self.send(&request.to_string());
        loop {
            let message = self.read().expect("an answer");
            if message.get("event").is_none() {
                assert_eq!(message["id"], "q");
                return message;
            }
        }
    }

    fn reserve(&mut self, cpu: f64, pid: u32) -> Value {
        let answer = self
            .ask(json!({"op": "reserve", "label": "test", "cpu": cpu, "memory": 0, "pid": pid}));
        assert!(answer["ok"].is_object(), "{answer}");
        answer["ok"].clone()
    }

    fn event(&mut self) -> Value {
        let event = self.read().expect("an event");
        assert_eq!(event["event"], "lease", "{event}");
        event
    }

    fn held(&mut self) -> f64 {
        self.ask(json!({"op": "snapshot"}))["ok"]["used"]["cpu"]
            .as_f64()
            .unwrap()
    }
}

fn holder() -> Child {
    Command::new("sleep").arg("120").spawn().unwrap()
}

const ME: fn() -> u32 = std::process::id;

#[test]
fn a_waiting_client_hears_of_its_grant() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let (mut a, mut b) = (service.client(), service.client());
    let first = a.reserve(4.0, ME());
    assert_eq!(first["state"], "granted");
    let second = b.reserve(3.0, ME());
    assert_eq!(second["state"], "waiting");
    assert_eq!(second["ahead"], 0);
    let release = json!({"op": "release", "lease": first["lease"]});
    assert_eq!(a.ask(release.clone())["ok"]["released"], true);
    let event = b.event();
    assert_eq!(
        (&event["state"], &event["cpu"]),
        (&json!("granted"), &json!(3.0))
    );
    assert_eq!(event["lease"], second["lease"]);
    // Again, and after someone else got it.
    assert_eq!(a.ask(release)["ok"]["released"], false);
    assert_eq!(a.held(), 3.0);
}

#[test]
fn a_share_ends_when_its_holder_is_killed() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let mut process = holder();
    let (mut a, mut b) = (service.client(), service.client());
    a.reserve(4.0, process.id());
    // Its connection does not matter.
    drop(a);
    assert_eq!(b.reserve(4.0, ME())["state"], "waiting");
    process.kill().unwrap();
    let killed = Instant::now();
    assert_eq!(b.event()["state"], "granted");
    let took = killed.elapsed();
    assert!(took < Duration::from_secs(3), "took {took:?}");
    process.wait().unwrap();
}

#[test]
fn a_repeated_request_is_the_same_one() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let id = "0123456789abcdef0123456789abcdef";
    let request = json!({"op": "reserve", "lease": id, "label": "x", "cpu": 2, "pid": ME()});
    // Its answer is lost.
    let mut a = service.client();
    let mut first = request.clone();
    first["id"] = json!(1);
    a.send(&first.to_string());
    drop(a);
    let mut b = service.client();
    for _ in 0..2 {
        let answer = b.ask(request.clone());
        assert_eq!(answer["ok"]["state"], "granted");
        assert_eq!(answer["ok"]["lease"], id);
    }
    assert_eq!(b.held(), 2.0);
    let release = json!({"op": "release", "lease": id});
    assert_eq!(b.ask(release)["ok"]["released"], true);
    assert_eq!(b.held(), 0.0);
    let odd = json!({"op": "reserve", "lease": "x", "label": "x", "cpu": 2, "pid": ME()});
    assert_eq!(b.ask(odd)["error"]["code"], "invalid_request");
}

#[test]
fn a_request_nobody_came_back_for_is_not_granted() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let (mut a, mut b, mut c) = (service.client(), service.client(), service.client());
    let held = a.reserve(4.0, ME())["lease"].clone();
    let left = b.reserve(4.0, ME())["lease"].clone();
    c.reserve(3.0, ME());
    drop(b);
    // Until the service has noticed.
    std::thread::sleep(Duration::from_millis(500));
    // The holder of what was left lives on.
    a.ask(json!({"op": "release", "lease": held}));
    while c.event()["state"] != "granted" {}
    assert_eq!(a.held(), 3.0);
    let claim = json!({"op": "claim", "lease": left});
    assert_eq!(a.ask(claim)["ok"]["state"], "waiting");
}

/// Any request can be the one that lets others go ahead of a client that left.
#[test]
fn a_grant_is_announced_whatever_led_to_it() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let (mut a, mut b, mut c) = (service.client(), service.client(), service.client());
    let held = a.reserve(4.0, ME())["lease"].clone();
    b.reserve(4.0, ME());
    c.reserve(3.0, ME());
    drop(b);
    std::thread::sleep(Duration::from_millis(500));
    a.ask(json!({"op": "release", "lease": held}));
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1500) {
        let lost = json!({"op": "claim", "lease": "none"});
        assert_eq!(a.ask(lost)["error"]["code"], "lease_lost");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(a.held(), 3.0);
    while c.event()["state"] != "granted" {}
}

/// Told of a grant that is not written down, a client would rely on something
/// that the next run gives to someone else.
#[test]
fn nothing_is_granted_that_cannot_be_written_down() {
    let mut service = Service::start("cpu = 4\naccount_share = 100");
    let mut a = service.client();
    a.reserve(1.0, ME());
    // In the way of the file, for root as well.
    let blocked = service.path().join("state/leases.new");
    std::fs::create_dir(&blocked).unwrap();
    a.send(&json!({"id": 1, "op": "reserve", "label": "x", "cpu": 2, "pid": ME()}).to_string());
    assert!(a.read().is_none());
    assert!(!service.process.take().unwrap().wait().unwrap().success());

    std::fs::remove_dir(&blocked).unwrap();
    service.run();
    assert_eq!(service.client().held(), 1.0);
}

/// A client in line takes a service that says nothing for one that hangs.
#[test]
fn a_slow_disk_does_not_make_the_service_look_dead() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let (mut a, mut b) = (service.client(), service.client());
    let held = a.reserve(4.0, ME())["lease"].clone();
    b.reserve(4.0, ME());
    // Writing to it takes until someone reads it.
    let slow = service.path().join("state/leases.new");
    let made = Command::new("mkfifo").arg(&slow).status().unwrap();
    assert!(made.success());
    a.send(&json!({"id": 1, "op": "release", "lease": held}).to_string());
    std::thread::sleep(Duration::from_millis(300));

    let start = Instant::now();
    b.send(&json!({"id": 7, "op": "hello", "protocol": 1, "pid": ME()}).to_string());
    // Not the grant, which is not written down.
    assert_eq!(b.read().unwrap()["id"], 7);
    assert!(start.elapsed() < Duration::from_secs(1));

    std::fs::read(&slow).unwrap();
    assert_eq!(b.event()["state"], "granted");
    assert_eq!(a.read().unwrap()["ok"]["released"], true);
}

/// What a client reads last is what is true, also if it asks while there is
/// news on its way.
#[test]
fn no_news_arrives_after_a_newer_answer() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let mut a = service.client();
    a.reserve(4.0, ME());
    let others: Vec<Value> = (0..40)
        .map(|_| a.reserve(4.0, ME())["lease"].clone())
        .collect();
    let mut b = service.client();
    let mine = b.reserve(4.0, ME());
    let mut ahead = mine["ahead"].as_u64().unwrap();
    assert_eq!(ahead, 40);
    // Each of these moves it up by one, many while the one before is
    // being written down.
    let releases: Vec<_> = others
        .chunks(5)
        .map(|leases| {
            let (mut c, leases) = (service.client(), leases.to_vec());
            std::thread::spawn(move || {
                for lease in leases {
                    c.ask(json!({"op": "release", "lease": lease}));
                }
            })
        })
        .collect();
    let claim = json!({"id": 1, "op": "claim", "lease": mine["lease"]}).to_string();
    // Reads up to an answer.
    let mut check = |b: &mut Client| {
        loop {
            let message = b.read().unwrap();
            let answer = message.get("ok");
            let now = answer.unwrap_or(&message)["ahead"].as_u64().unwrap();
            assert!(now <= ahead, "{now} ahead after {ahead}: {message}");
            ahead = now;
            if answer.is_some() {
                return ahead;
            }
        }
    };
    b.send(&claim);
    while check(&mut b) > 0 {
        b.send(&claim);
    }
    for release in releases {
        release.join().unwrap();
    }
    // What is still on its way after that answer counts as well.
    std::thread::sleep(Duration::from_millis(300));
    b.send(&claim);
    assert_eq!(check(&mut b), 0);
}

#[test]
fn a_killed_service_remembers_all_it_confirmed() {
    let mut service = Service::start("cpu = 1000\naccount_share = 100");
    let clients: Vec<_> = (0..8)
        .map(|_| {
            let mut client = service.client();
            std::thread::spawn(move || {
                let mut confirmed = vec![];
                for id in 1.. {
                    let request =
                        json!({"id": id, "op": "reserve", "label": "x", "cpu": 1, "pid": ME()});
                    if writeln!(client.reader.get_mut(), "{request}").is_err() {
                        break;
                    }
                    let Some(answer) = client.read() else { break };
                    // Slowed down after 200, and killed before.
                    confirmed.push(answer["ok"]["lease"].clone());
                }
                confirmed
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(100));
    service.kill();
    let confirmed: Vec<Value> = clients
        .into_iter()
        .flat_map(|c| c.join().unwrap())
        .collect();
    assert!(!confirmed.is_empty());
    service.run();
    let mut client = service.client();
    for lease in confirmed {
        let claim = json!({"op": "claim", "lease": lease});
        assert_eq!(client.ask(claim)["ok"]["state"], "granted", "{lease}");
    }
}

/// Each watched process takes a file descriptor.
#[cfg(target_os = "linux")]
#[test]
fn processes_that_hold_nothing_are_not_watched() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let pid = service.process.as_ref().unwrap().id();
    let open = || {
        std::fs::read_dir(format!("/proc/{pid}/fd"))
            .unwrap()
            .count()
    };
    let mut client = service.client();
    let before = open();
    let mut processes: Vec<Child> = (0..20).map(|_| holder()).collect();
    for process in &processes {
        let lease = client.reserve(1.0, process.id())["lease"].clone();
        client.ask(json!({"op": "release", "lease": lease}));
    }
    std::thread::sleep(Duration::from_millis(300));
    // The last one can be noticed a little later.
    assert!(open() <= before + 1, "{} and {before}", open());
    for process in &mut processes {
        process.kill().unwrap();
        process.wait().unwrap();
    }
}

/// The lease can be gone, or be another process's, by the time that its
/// holder would be watched.
#[cfg(target_os = "linux")]
#[test]
fn only_what_holds_a_lease_is_watched() {
    // SAFETY: takes a process ID and flags, and returns a new descriptor.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, ME(), 0) };
    if fd < 0 {
        // An old kernel, or a container that forbids it: nothing is watched,
        // and the service looks every second instead.
        eprintln!("skipped: no pidfd_open here");
        return;
    }
    // SAFETY: opened above, and nothing else owns it.
    drop(unsafe { <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fd as i32) });
    let service = Service::start("cpu = 4\naccount_share = 100");
    let pid = service.process.as_ref().unwrap().id();
    let watches = || {
        std::fs::read_dir(format!("/proc/{pid}/fd"))
            .unwrap()
            .filter_map(|fd| std::fs::read_link(fd.ok()?.path()).ok())
            .filter(|to| to.to_string_lossy().contains("pidfd"))
            .count()
    };
    let mut client = service.client();
    let mut other = holder();
    let ask = |pid: u32| json!({"op": "reserve", "lease": "a".repeat(32), "label": "x", "cpu": 1.0, "memory": 0, "pid": pid});
    client.ask(ask(ME()));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(watches(), 1);
    // Finds the first request, which keeps its holder.
    assert_eq!(client.ask(ask(other.id()))["ok"]["state"], "granted");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(watches(), 1);
    other.kill().unwrap();
    other.wait().unwrap();
}

/// A place is kept for a client that lost its connection, not for one that
/// ended: that would hold up the requests behind it.
#[test]
fn a_waiting_request_ends_with_its_holder() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let mut process = holder();
    let (mut a, mut b, mut c) = (service.client(), service.client(), service.client());
    a.reserve(2.0, ME());
    let first = b.reserve(4.0, process.id());
    assert_eq!(first["state"], "waiting");
    // Would fit, but its turn is after that.
    assert_eq!(c.reserve(2.0, ME())["ahead"], 1);
    drop(b);
    process.kill().unwrap();
    let killed = Instant::now();
    while c.event()["state"] != "granted" {}
    let took = killed.elapsed();
    assert!(took < Duration::from_secs(3), "took {took:?}");
    process.wait().unwrap();
    let claim = json!({"op": "claim", "lease": first["lease"]});
    assert_eq!(a.ask(claim)["error"]["code"], "lease_lost");
}

#[test]
fn a_killed_service_picks_up_where_it_was() {
    let mut service = Service::start("cpu = 8\naccount_share = 100");
    let (mut stays, mut ends) = (holder(), holder());
    let mut a = service.client();
    let kept = a.reserve(5.0, stays.id());
    a.reserve(3.0, ends.id());
    let mut b = service.client();
    let waiting = b.reserve(6.0, ME());
    assert_eq!(waiting["state"], "waiting");

    service.kill();
    assert!(a.read().is_none());
    ends.kill().unwrap();
    ends.wait().unwrap();
    // Less than what is held by now.
    std::fs::write(
        service.path().join("budget.toml"),
        "cpu = 4\naccount_share = 100",
    )
    .unwrap();
    service.run();

    let mut a = service.client();
    let claimed = a.ask(json!({"op": "claim", "lease": kept["lease"]}));
    assert_eq!(claimed["ok"]["state"], "granted");
    assert_eq!(claimed["ok"]["cpu"], 5.0);
    assert_eq!(a.held(), 5.0);
    let mut b = service.client();
    let claimed = b.ask(json!({"op": "claim", "lease": waiting["lease"]}));
    assert_eq!(claimed["ok"]["state"], "waiting");
    stays.kill().unwrap();
    stays.wait().unwrap();
    let event = b.event();
    assert_eq!(
        (&event["state"], &event["cpu"]),
        (&json!("granted"), &json!(4.0))
    );
}

#[test]
fn a_share_can_be_passed_to_another_process() {
    let service = Service::start("cpu = 4\naccount_share = 100");
    let (mut first, mut second) = (holder(), holder());
    let mut a = service.client();
    let lease = a.reserve(4.0, first.id())["lease"].clone();
    let answer = a.ask(json!({"op": "claim", "lease": lease, "pid": second.id()}));
    assert_eq!(answer["ok"]["state"], "granted");
    first.kill().unwrap();
    first.wait().unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(a.held(), 4.0);
    second.kill().unwrap();
    second.wait().unwrap();
    assert_eq!(a.event()["state"], "gone");
    assert_eq!(a.held(), 0.0);
}

#[test]
fn only_a_running_process_of_the_account_can_hold_a_share() {
    let service = Service::start("cpu = 4");
    let mut client = service.client();
    let mut ended = Command::new("true").spawn().unwrap();
    ended.wait().unwrap();
    let mut refused = |request: Value| {
        let mut full = json!({"op": "reserve", "label": "x", "cpu": 1});
        full.as_object_mut()
            .unwrap()
            .extend(request.as_object().unwrap().clone());
        let answer = client.ask(full);
        assert_eq!(answer["error"]["code"], "invalid_holder", "{answer}");
    };
    refused(json!({"pid": ended.id()}));
    refused(json!({"pid": 0}));
    // The right ID with another start time: it was reused.
    refused(json!({"pid": ME(), "start": 1}));
    // In a container it can belong to the account of the tests.
    let first = Command::new("ps").args(["-o", "uid=", "-p", "1"]).output();
    let owner = String::from_utf8(first.unwrap().stdout).unwrap();
    // SAFETY: geteuid only reads this process's identity.
    let me = unsafe { libc::geteuid() };
    if me != 0 && owner.trim().parse::<u32>().is_ok_and(|uid| uid != me) {
        refused(json!({"pid": 1}));
    }
    assert_eq!(client.held(), 0.0);
}

#[test]
fn unusual_requests_do_no_harm() {
    let service = Service::start("cpu = 4");
    let mut client = service.stranger();
    let code = |answer: Value| answer["error"]["code"].as_str().unwrap_or("").to_string();
    assert_eq!(
        code(client.ask(json!({"op": "snapshot"}))),
        "invalid_request"
    );
    let newer = json!({"op": "hello", "protocol": 2, "pid": ME()});
    assert_eq!(code(client.ask(newer)), "incompatible");
    let elsewhere = json!({"op": "hello", "protocol": 1, "pid": 1});
    assert_eq!(code(client.ask(elsewhere)), "unsupported");
    // Fields added later are ignored.
    let hello = json!({"op": "hello", "protocol": 1, "pid": ME(), "new": [1]});
    assert!(client.ask(hello)["ok"]["features"].is_array());
    assert_eq!(code(client.ask(json!({"op": "resize"}))), "unsupported");
    assert_eq!(
        code(client.ask(json!({"op": "reserve"}))),
        "invalid_request"
    );
    for cpu in [json!(-3), json!(0), json!("2")] {
        let request = json!({"op": "reserve", "label": "x", "cpu": cpu, "pid": ME()});
        assert_eq!(code(client.ask(request)), "invalid_request");
    }
    let lost = json!({"op": "claim", "lease": "none"});
    assert_eq!(code(client.ask(lost)), "lease_lost");
    assert_eq!(client.held(), 0.0);

    client.send("not json");
    assert!(client.read().is_none());
    let mut long = service.client();
    let _ = long.reader.get_mut().write_all(&vec![b'x'; 200 * 1024]);
    assert!(long.read().is_none());
    // As long, but a complete request.
    let mut long = service.client();
    let label = "x".repeat(65 * 1024);
    let request = json!({"id": 1, "op": "reserve", "label": label, "cpu": 1, "pid": ME()});
    let _ = writeln!(long.reader.get_mut(), "{request}");
    assert!(long.read().is_none());
    assert_eq!(service.client().held(), 0.0);
}

#[test]
fn an_account_can_have_only_so_many_requests_waiting() {
    let service = Service::start("cpu = 1\naccount_share = 100");
    let mut client = service.client();
    for _ in 0..65 {
        client.reserve(1.0, ME());
    }
    let more = json!({"op": "reserve", "label": "x", "cpu": 1, "pid": ME()});
    assert_eq!(client.ask(more)["error"]["code"], "too_many");
}

#[test]
fn a_second_service_does_not_take_over() {
    let service = Service::start("cpu = 1");
    let output = service.command().output().unwrap();
    assert!(!output.status.success());
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(log.contains("already running"), "{log}");
    assert_eq!(service.client().held(), 0.0);
}
