//! The workload's syscall filter: deny by default, allow what ordinary
//! programs need.
//!
//! The allowlist is the one Docker, containerd and Podman ship: moby's
//! `seccomp/default.json`, vendored unchanged from github.com/moby/profiles
//! (Apache-2.0) at commit `2ceae35d351c156cb5a8efc0fdc4a08cf94569d8`, SHA-256
//! `6416b47770785a41ac59073cdc77d9fe98517df2799dc83ef207e622de3053f6`. It
//! tracks new syscalls (`clone3`, `close_range`, `futex_waitv`, ...) and its
//! argument filters have years of use behind them; a hand-written list fails
//! every syscall it forgets with `EPERM`, in places nobody looks.
//!
//! The file carries conditions -- architecture, capabilities held, minimum
//! kernel -- that Docker's engine resolves before runc sees anything. This
//! module resolves them for the guest's architecture and the capabilities the
//! workload is granted, then applies Capsem's own denials on top. It runs on
//! the host and hands the launcher a finished OCI `linux.seccomp` object.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

const MOBY_DEFAULT: &str = include_str!("seccomp/moby_default.json");
/// BLAKE3 of the vendored file, so an edit to it is a visible decision.
pub const MOBY_DEFAULT_BLAKE3: &str = "fb6eae60ed8b80c6584b3dd7078f5a4cba9baca0b76cb225c6454eb2e36866bc";

/// What the workload holds inside its namespaces. `CAP_SYS_ADMIN` is never
/// among them: without it the allowlist already denies `mount`, `setns`,
/// `unshare`, `bpf` and namespace-creating `clone`, and `clone3` returns
/// `ENOSYS` so libc falls back to the filtered `clone`.
pub const WORKLOAD_CAPABILITIES: &[&str] = &[
    "CAP_CHOWN",
    "CAP_DAC_OVERRIDE",
    "CAP_FOWNER",
    "CAP_SETGID",
    "CAP_SETUID",
];

/// What a workload presents, which decides the one exception its filter
/// makes. Images declare it with the `org.capsem.surface` label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// A terminal workload: no namespace creation at all.
    Terminal,
    /// An Xpra GUI workload. Chromium's sandbox (Electron apps included)
    /// moves each renderer into new user, PID and network namespaces and
    /// chroots it, so exactly those are allowed. Mount, IPC, UTS and cgroup
    /// namespaces stay denied, and the socket rules still refuse netfilter
    /// netlink inside the new network namespace, where the workload holds
    /// CAP_NET_ADMIN.
    Xpra,
}

impl Surface {
    /// The surface an image's labels declare; terminal unless it says xpra.
    pub fn from_label(label: Option<&str>) -> Result<Self> {
        match label {
            None | Some("terminal") => Ok(Self::Terminal),
            Some("xpra") => Ok(Self::Xpra),
            Some(other) => bail!("unknown org.capsem.surface {other:?}: expected terminal or xpra"),
        }
    }
}

/// Every CLONE_NEW* bit moby's allowlist refuses without CAP_SYS_ADMIN.
const CLONE_NEW_ANY: u64 = 0x7E02_0000;
const CLONE_NEWUSER: u64 = 0x1000_0000;
const CLONE_NEWPID: u64 = 0x2000_0000;
const CLONE_NEWNET: u64 = 0x4000_0000;
/// Only unshare() and clone3() can ask for a time namespace, so moby's
/// clone mask leaves it out; the unshare rule must refuse it explicitly.
const CLONE_NEWTIME: u64 = 0x80;

const AF_UNIX: u64 = 1;
const AF_INET: u64 = 2;
const AF_INET6: u64 = 10;
const AF_NETLINK: u64 = 16;
/// Every netlink protocol a workload may open. Anything absent is refused:
/// netfilter (nf_tables), xfrm, crypto and generic netlink are kernel attack
/// surface no catalog image needs.
const NETLINK_PROTOCOLS: [u64; 4] = [NETLINK_ROUTE, NETLINK_SOCK_DIAG, NETLINK_AUDIT, NETLINK_KOBJECT_UEVENT];
/// `ip`, libc's getifaddrs() and getaddrinfo(), Chromium.
const NETLINK_ROUTE: u64 = 0;
/// `ss`.
const NETLINK_SOCK_DIAG: u64 = 4;
/// libaudit, which shadow and PAM link on Debian. Refused with EPERM,
/// `useradd`, `groupadd`, `chpasswd` and `su` abort, and so do the package
/// scripts that call them. Sending needs CAP_AUDIT_WRITE, which a workload
/// does not hold.
const NETLINK_AUDIT: u64 = 9;
/// libudev device monitors in GUI applications.
const NETLINK_KOBJECT_UEVENT: u64 = 15;

/// The resolved filter for `arch` (OCI name: `arm64`, `amd64`) and the
/// workload's surface.
pub fn workload_seccomp(arch: &str, surface: Surface) -> Result<Value> {
    let moby: Value = serde_json::from_str(MOBY_DEFAULT).context("parse vendored seccomp allowlist")?;
    let scmp_arch = match arch {
        "arm64" => "SCMP_ARCH_AARCH64",
        "amd64" => "SCMP_ARCH_X86_64",
        other => bail!("no seccomp architecture for {other}"),
    };
    // The native ABI only. The guest kernels are built without 32-bit compat,
    // and a filter that admitted SCMP_ARCH_ARM or SCMP_ARCH_X86 would also
    // admit their multiplexed `socketcall`, around the family rules below.
    anyhow::ensure!(
        moby["archMap"]
            .as_array()
            .context("archMap")?
            .iter()
            .any(|entry| entry["architecture"] == scmp_arch),
        "vendored allowlist has no entry for this architecture"
    );
    let architectures = vec![Value::from(scmp_arch)];

    let mut syscalls = Vec::new();
    for rule in moby["syscalls"].as_array().context("syscalls")? {
        if !applies(rule, arch)? {
            continue;
        }
        let mut names: Vec<Value> = rule["names"].as_array().context("rule names")?.clone();
        // `socket` is re-added below with the families a workload may open;
        // `socketcall` would open any family, unfiltered.
        names.retain(|name| name != "socket" && name != "socketcall");
        if names.is_empty() {
            continue;
        }
        let mut resolved = json!({ "names": names, "action": rule["action"] });
        for key in ["args", "errnoRet"] {
            if let Some(value) = rule.get(key) {
                resolved[key] = value.clone();
            }
        }
        syscalls.push(resolved);
    }
    syscalls.extend(socket_rules());
    if surface == Surface::Xpra {
        syscalls.extend(chromium_sandbox_rules());
    }

    Ok(json!({
        "defaultAction": moby["defaultAction"],
        "defaultErrnoRet": moby["defaultErrnoRet"],
        "architectures": architectures,
        "syscalls": syscalls,
    }))
}

/// Whether a moby rule holds for this workload: every `includes` condition
/// met and no `excludes` condition met.
fn applies(rule: &Value, arch: &str) -> Result<bool> {
    let holds = |conditions: &Value| -> Result<bool> {
        let arches = conditions["arches"].as_array();
        let caps = conditions["caps"].as_array();
        let arch_ok = arches.is_none_or(|arches| arches.iter().any(|value| value == arch));
        let caps_ok = caps.is_none_or(|caps| {
            caps.iter()
                .all(|cap| cap.as_str().is_some_and(|cap| WORKLOAD_CAPABILITIES.contains(&cap)))
        });
        if let Some(min) = conditions["minKernel"].as_str() {
            // The guest kernel is 6.18; a rule needing a newer one would be a
            // silent no-op, so it fails loudly instead.
            let (major, minor) = min.split_once('.').context("minKernel")?;
            if (major.parse::<u32>()?, minor.parse::<u32>()?) > (6, 18) {
                bail!("vendored allowlist needs kernel {min}, newer than the guest's");
            }
        }
        Ok(arch_ok && caps_ok)
    };
    let included = match rule.get("includes") {
        Some(conditions) if conditions.as_object().is_some_and(|object| !object.is_empty()) => holds(conditions)?,
        _ => true,
    };
    let excluded = match rule.get("excludes") {
        Some(conditions) if conditions.as_object().is_some_and(|object| !object.is_empty()) => {
            let arches = conditions["arches"].as_array();
            let caps = conditions["caps"].as_array();
            arches.is_some_and(|arches| arches.iter().any(|value| value == arch))
                || caps.is_some_and(|caps| {
                    caps.iter()
                        .any(|cap| cap.as_str().is_some_and(|cap| WORKLOAD_CAPABILITIES.contains(&cap)))
                })
        }
        _ => false,
    };
    Ok(included && !excluded)
}

/// Chromium's namespace sandbox: clone and unshare with only the user, PID
/// and network namespace bits, and chroot into its empty directory. runc
/// ORs rules for one syscall, so these widen moby's clone rule by exactly
/// those three bits and nothing else.
fn chromium_sandbox_rules() -> Vec<Value> {
    let refused = (CLONE_NEW_ANY | CLONE_NEWTIME) & !(CLONE_NEWUSER | CLONE_NEWPID | CLONE_NEWNET);
    let namespaces = |name: &str| {
        json!({
            "names": [name],
            "action": "SCMP_ACT_ALLOW",
            "args": [{"index": 0, "value": refused, "valueTwo": 0, "op": "SCMP_CMP_MASKED_EQ"}],
        })
    };
    vec![
        namespaces("clone"),
        namespaces("unshare"),
        json!({"names": ["chroot"], "action": "SCMP_ACT_ALLOW"}),
    ]
}

/// One rule per family and per netlink protocol, never one rule with several
/// conditions on the same argument: runc turns those into an OR, and "not
/// vsock and not netlink" would allow everything. vsock is absent, so it is
/// denied. Every condition is an equality: libseccomp compares the whole
/// 64-bit register while the kernel reads a 32-bit int, so an exclusion such
/// as "not netfilter" would hold for that same protocol with a high bit set.
fn socket_rules() -> Vec<Value> {
    let allow = |conditions: &[(u64, u64)]| {
        let args: Vec<Value> = conditions
            .iter()
            .map(|(index, value)| json!({"index": index, "value": value, "op": "SCMP_CMP_EQ"}))
            .collect();
        json!({ "names": ["socket"], "action": "SCMP_ACT_ALLOW", "args": args })
    };
    let families = [AF_UNIX, AF_INET, AF_INET6].map(|family| allow(&[(0, family)]));
    let netlink = NETLINK_PROTOCOLS.map(|protocol| allow(&[(0, AF_NETLINK), (2, protocol)]));
    families.into_iter().chain(netlink).collect()
}

#[cfg(test)]
mod tests;
