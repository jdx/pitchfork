# pitchfork-client

Reserve CPU and memory from the budget that [pitchfork](https://pitchfork.jdx.dev)
shares between the programs and accounts of a machine, so that together they do
not start more than it can take.

An administrator sets up the budget once:

```sh
sudo pitchfork budget enable --cpu 48 --memory 200GB
```

Programs then ask for a share before they start work:

```rust,no_run
use pitchfork_client::{Amount, Client, Request, State};
use std::time::Duration;

fn main() -> Result<(), pitchfork_client::Error> {
    let client = Client::connect()?;
    let request = Request::new("nightly build", Amount::new(8.0, 16 << 30));
    let mut lease = client.reserve(&request)?;
    while let State::Waiting(waiting) = lease.wait(Duration::from_secs(60))? {
        println!("{} ahead", waiting.ahead);
    }
    // Work with no more than `lease.state().granted()`.
    lease.release()
}
```

- It blocks and needs no async runtime. To wait for several things at once, a
  lease has a handle for `poll`, `epoll` or `kqueue`.
- It prints nothing and never starts pitchfork. Without a budget on the machine,
  `connect` fails with `Error::NotRunning`, and the program can go its own way.
- A share ends when it is released or when the process that holds it ends, and
  survives a restart of the budget service.
- The library and pitchfork can be updated in any order.

Linux and macOS are supported. The budget needs a version of pitchfork that has
`pitchfork budget`. See the [documentation](https://docs.rs/pitchfork-client), the
[guide](https://pitchfork.jdx.dev/guides/resource-reservations) and, to do without
this library, the
[protocol](https://pitchfork.jdx.dev/reference/budget-protocol).
