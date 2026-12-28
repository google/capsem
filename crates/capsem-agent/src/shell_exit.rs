//! What it means for the sandbox that its terminal shell ended.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use capsem_proto::{encode_guest_msg, GuestToHost, VSOCK_PORT_LIFECYCLE};

use crate::vsock_io::{vsock_connect, write_all_fd, VSOCK_HOST_CID};

/// Set by the host when the sandbox was created with an image.
const WORKLOAD_ENV: &str = "CAPSEM_WORKLOAD";
/// Present once an image is set up, also for one added after creation.
const IMAGE_READY: &str = "/root/.capsem-image/ready";

/// Without an image the terminal shell is the sandbox's workload, so its end
/// stops the sandbox. With one, the shell only hands the terminal over to the
/// workload, which must outlive it.
pub(crate) fn ends_sandbox(boot_env: &[(String, String)]) -> bool {
    ends_sandbox_with(boot_env, std::path::Path::new(IMAGE_READY).exists())
}

fn ends_sandbox_with(boot_env: &[(String, String)], image_ready: bool) -> bool {
    let workload = boot_env
        .iter()
        .any(|(name, value)| name == WORKLOAD_ENV && !value.is_empty());
    !workload && !image_ready
}

/// Ask the host for an ordinary shutdown, as `shutdown` in the guest does.
pub(crate) fn request_shutdown() -> std::io::Result<()> {
    let frame = encode_guest_msg(&GuestToHost::ShutdownRequest).map_err(std::io::Error::other)?;
    // SAFETY: `vsock_connect` returns a descriptor nothing else owns.
    let host = unsafe { OwnedFd::from_raw_fd(vsock_connect(VSOCK_HOST_CID, VSOCK_PORT_LIFECYCLE)?) };
    write_all_fd(host.as_raw_fd(), &frame)
}

#[cfg(test)]
mod tests;
