// capsem-sysutil: Multi-call guest system helpers.
//
// Dispatches on argv[0] (busybox pattern). Symlinked at boot by capsem-init:
//   /sbin/halt      -> /run/capsem-sysutil
//   /sbin/poweroff  -> /run/capsem-sysutil
//   /sbin/reboot    -> /run/capsem-sysutil
//   /usr/local/bin/suspend -> /run/capsem-sysutil
//   /usr/local/bin/xdg-open -> /run/capsem-sysutil
//   /usr/local/bin/capsem-open -> /run/capsem-sysutil
//
// Lifecycle commands use vsock:5004 independently of the agent. Browser
// requests use only the guest-local socket, not direct host authority.

#[path = "../preparation.rs"]
mod preparation;

#[path = "../vsock_io.rs"]
mod vsock_io;

use std::io::{self, Read, Write};
use std::process;
use std::thread;
use std::time::Duration;

use capsem_proto::{encode_guest_msg, GuestToHost, SHUTDOWN_GRACE_SECS, VSOCK_PORT_LIFECYCLE};
use vsock_io::{write_all_fd, VSOCK_HOST_CID};

fn countdown(label: &str) {
    let countdown_secs = SHUTDOWN_GRACE_SECS as u32 + 1;
    for i in (1..=countdown_secs).rev() {
        eprint!("\r[capsem] {label} in {i}...");
        let _ = io::stderr().flush();
        thread::sleep(Duration::from_secs(1));
    }
    eprintln!("\r[capsem] {label}...        ");
}

fn send_lifecycle_msg(msg: &GuestToHost) -> io::Result<()> {
    let fd = vsock_io::vsock_connect(VSOCK_HOST_CID, VSOCK_PORT_LIFECYCLE)?;
    let frame = match encode_guest_msg(msg) {
        Ok(f) => f,
        Err(e) => {
            unsafe {
                nix::libc::close(fd);
            }
            return Err(io::Error::other(e));
        }
    };
    let res = write_all_fd(fd, &frame);
    unsafe {
        nix::libc::close(fd);
    }
    res
}

/// Extract the command name from argv[0], stripping path prefixes.
fn command_name(argv0: &str) -> &str {
    argv0.rsplit('/').next().unwrap_or(argv0)
}

/// Check if this is a reboot request (shutdown -r or direct reboot invocation).
fn is_reboot_request(cmd: &str, args: &[String]) -> bool {
    if cmd == "reboot" {
        return true;
    }
    // Only "shutdown -r" means reboot. halt/poweroff don't support -r.
    cmd == "shutdown" && args.iter().any(|a| a == "-r")
}

fn print_help(cmd: &str) {
    println!("Usage: {cmd} [OPTIONS]");
    println!("Capsem sandbox lifecycle command.");
    println!();
    match cmd {
        "shutdown" | "halt" | "poweroff" => {
            println!("Stops the sandbox cleanly through the host service.");
            println!("Accepted flags: -h, -P (default behavior), -r (error: reboot not supported)");
        }
        "suspend" => {
            println!("Suspends the sandbox (persistent VMs only).");
            println!("Use 'capsem resume <name>' on the host to restore.");
        }
        "reboot" => {
            println!("Reboot is not supported in capsem sandbox.");
        }
        _ => {
            println!("Commands: shutdown, halt, poweroff, reboot, suspend, verify-blob <blake3:digest> <size>");
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = command_name(&args[0]);

    if cmd == "capsem-prepare" {
        process::exit(preparation::run(&args[1..]));
    }

    if cmd == "capsem-credential-login" {
        if args.len() != 1
            || submit_credential_login(capsem_proto::browser::BROWSER_SOCKET, io::stdin().lock()).is_err()
        {
            eprintln!("[capsem] credential login submission failed");
            process::exit(1);
        }
        return;
    }

    if matches!(cmd, "xdg-open" | "capsem-open") {
        if open_browser(capsem_proto::browser::BROWSER_SOCKET, &args[1..]).is_err() {
            // Login challenge URLs never enter diagnostics.
            eprintln!("[capsem] browser request failed; expected one HTTP(S) URL");
            process::exit(1);
        }
        return;
    }

    // Handle --help for any command
    if args.iter().any(|a| a == "--help" || (a == "-h" && cmd != "shutdown")) {
        print_help(cmd);
        process::exit(0);
    }

    match cmd {
        "shutdown" | "halt" | "poweroff" => {
            if is_reboot_request(cmd, &args[1..]) {
                eprintln!("[capsem] reboot is not supported in capsem sandbox");
                process::exit(1);
            }
            countdown("Shutting down");
            if let Err(e) = send_lifecycle_msg(&GuestToHost::ShutdownRequest) {
                eprintln!("[capsem] failed to send shutdown request: {e}");
                process::exit(1);
            }
        }
        "reboot" => {
            eprintln!("[capsem] reboot is not supported in capsem sandbox");
            process::exit(1);
        }
        "suspend" => {
            countdown("Suspending");
            if let Err(e) = send_lifecycle_msg(&GuestToHost::SuspendRequest) {
                eprintln!("[capsem] failed to send suspend request: {e}");
                process::exit(1);
            }
        }
        _ => {
            // Direct invocation as capsem-sysutil
            if args.len() > 1 {
                match args[1].as_str() {
                    "verify-blob" => {
                        let result = (|| -> io::Result<()> {
                            if args.len() != 4 {
                                return Err(io::Error::new(
                                    io::ErrorKind::InvalidInput,
                                    "verify-blob requires BLAKE3 digest and byte count",
                                ));
                            }
                            let size = args[3]
                                .parse::<u64>()
                                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid blob size"))?;
                            capsem_crypto::verify::blake3(io::stdin().lock(), &args[2], size)?;
                            Ok(())
                        })();
                        if let Err(error) = result {
                            eprintln!("[capsem] blob verification failed: {error}");
                            process::exit(1);
                        }
                    }
                    "shutdown" | "halt" | "poweroff" => {
                        countdown("Shutting down");
                        if let Err(e) = send_lifecycle_msg(&GuestToHost::ShutdownRequest) {
                            eprintln!("[capsem] failed to send shutdown request: {e}");
                            process::exit(1);
                        }
                    }
                    "suspend" => {
                        countdown("Suspending");
                        if let Err(e) = send_lifecycle_msg(&GuestToHost::SuspendRequest) {
                            eprintln!("[capsem] failed to send suspend request: {e}");
                            process::exit(1);
                        }
                    }
                    "reboot" => {
                        eprintln!("[capsem] reboot is not supported in capsem sandbox");
                        process::exit(1);
                    }
                    "--help" => {
                        print_help("capsem-sysutil");
                        process::exit(0);
                    }
                    other => {
                        eprintln!("[capsem] unknown command: {other}");
                        eprintln!("Available: shutdown, halt, poweroff, reboot, suspend, verify-blob");
                        process::exit(1);
                    }
                }
            } else {
                print_help("capsem-sysutil");
                process::exit(1);
            }
        }
    }
}

fn submit_credential_login(socket: impl AsRef<std::path::Path>, input: impl Read) -> io::Result<()> {
    use capsem_crypto::secrets::Zeroizing;
    use capsem_proto::credential_login::{CredentialLoginSubmission, MAX_LOGIN_MATERIAL_BYTES};

    // Allow JSON escapes while bounding the explicit submission before parsing.
    const MAX_JSON_BYTES: usize = MAX_LOGIN_MATERIAL_BYTES * 6 + 256;
    let mut buffer = Zeroizing::new(Vec::new());
    input.take(MAX_JSON_BYTES as u64 + 1).read_to_end(&mut buffer)?;
    if buffer.len() > MAX_JSON_BYTES {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let submission: CredentialLoginSubmission =
        serde_json::from_slice(&buffer).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    submission.ticket.validate().map_err(io::Error::other)?;
    let frame =
        Zeroizing::new(encode_guest_msg(&GuestToHost::CredentialLogin { submission }).map_err(io::Error::other)?);
    let sender = std::os::unix::net::UnixDatagram::unbound()?;
    sender.set_write_timeout(Some(Duration::from_secs(2)))?;
    sender.send_to(&frame, socket)?;
    Ok(())
}

fn open_browser(socket: impl AsRef<std::path::Path>, args: &[String]) -> io::Result<()> {
    let [value] = args else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    };
    let url = capsem_proto::browser::browser_url(value).map_err(io::Error::other)?;
    let frame = encode_guest_msg(&GuestToHost::OpenUrl {
        url: capsem_proto::browser::BrowserUrl(url),
    })
    .map_err(io::Error::other)?;
    let sender = std::os::unix::net::UnixDatagram::unbound()?;
    sender.set_write_timeout(Some(Duration::from_secs(2)))?;
    sender.send_to(&frame, socket)?;
    Ok(())
}

#[cfg(test)]
#[path = "capsem_sysutil/tests.rs"]
mod tests;
