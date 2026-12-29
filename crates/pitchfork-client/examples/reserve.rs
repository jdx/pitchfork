//! Run a command once this machine's shared budget has room for it:
//!
//! ```sh
//! cargo run --example reserve -- 8 16000000000 cargo build
//! ```

use pitchfork_client::{Amount, Client, Error, Request, State};
use std::process::{Command, ExitCode};
use std::time::Duration;

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: reserve <cores> <bytes> <command> [args]";
    let amount = Amount::new(
        args.next().ok_or(usage)?.parse()?,
        args.next().ok_or(usage)?.parse()?,
    );
    let program = args.next().ok_or(usage)?;
    let mut command = Command::new(&program);
    command.args(args);

    let client = match Client::connect() {
        Ok(client) => client,
        Err(Error::NotRunning) => {
            eprintln!("no shared budget here, starting right away");
            return finish(command);
        }
        Err(e) => return Err(e.into()),
    };
    let mut lease = client.reserve(&Request::new(program, amount))?;
    let mut state = lease.state();
    loop {
        match state {
            State::Granted(got) => {
                eprintln!("reserved {} cores and {} bytes", got.cpu, got.memory);
                break;
            }
            State::Waiting(waiting) => {
                eprintln!("waiting: {} ahead, {:?}", waiting.ahead, waiting.reason);
            }
            _ => {}
        }
        state = lease.wait(Duration::from_secs(60))?;
    }
    let status = finish(command);
    // The share ends with this process in any case, so this changes nothing
    // about how the command went.
    if let Err(e) = lease.release() {
        eprintln!("could not release the share: {e}");
    }
    status
}

fn finish(mut command: Command) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let code = command.status()?.code().unwrap_or(1);
    Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
}
