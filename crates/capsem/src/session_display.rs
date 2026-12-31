//! How `capsem list`, `capsem info` and `capsem network` describe sessions
//! and networks on screen.
use crate::client::{NetworkInfo, NetworkLogEvent, SessionInfo};
use crate::printable;

pub(crate) fn table_prefix(text: &str, max_bytes: usize) -> &str {
    &text[..text.floor_char_boundary(max_bytes)]
}

pub(crate) fn format_uptime(secs: Option<u64>) -> String {
    match secs {
        None | Some(0) => "-".into(),
        Some(s) => {
            let days = s / 86400;
            let hours = (s % 86400) / 3600;
            let mins = (s % 3600) / 60;
            if days > 0 {
                format!("{}d {}h", days, hours)
            } else if hours > 0 {
                format!("{}h {:02}m", hours, mins)
            } else {
                format!("{}m", mins.max(1))
            }
        }
    }
}

/// The one line saying why a session cannot run, if it cannot.
///
/// The service splits the reason across two fields on purpose: a crashed VM
/// carries its `process.log` tail in `last_error`, one the service refuses to
/// resume carries the validation failure in `resume_blocked_reason`, and a
/// healthy session carries neither. Matching a field to a particular status is
/// how a `Stopped` VM that can never start came to print as a plain row.
pub(crate) fn session_blocked_reason(info: &SessionInfo) -> Option<String> {
    info.last_error
        .as_deref()
        .or(info.resume_blocked_reason.as_deref())
        .map(failure_line)
}

/// The line of a failure's log tail that names the cause. It may quote the
/// guest's console.
pub(crate) fn failure_line(log_tail: &str) -> String {
    printable::line(&capsem_core::session::boot_failure_summary(log_tail))
}

/// A command as one table cell, cut to fit a terminal.
pub(crate) fn command_cell(command: &str) -> String {
    let command = printable::line(command);
    if command.len() > 80 {
        format!("{}...", table_prefix(&command, 77))
    } else {
        command
    }
}

pub(crate) fn print_session_info(info: &SessionInfo) {
    println!("Session: {}", info.id);
    if let Some(name) = &info.name {
        println!("Name:    {}", name);
    }
    println!("Status:  {}", info.status);
    // `capsem info` is what a user reaches for after `capsem list` shows a VM
    // that will not run. Printing the status without the reason sent them to
    // `capsem logs` to learn something the service had already returned here.
    if let Some(reason) = session_blocked_reason(info) {
        println!("Problem: {}", reason);
        if info.last_error.is_some() {
            println!("Logs:    capsem logs {}", info.id);
        }
    }
    if info.pid > 0 {
        println!("PID:     {}", info.pid);
    }

    if info.ram_mb.is_some() || info.cpus.is_some() || info.version.is_some() {
        println!();
        if let Some(ram) = info.ram_mb {
            println!("RAM:     {} GB", ram / 1024);
        }
        if let Some(cpus) = info.cpus {
            println!("CPUs:    {}", cpus);
        }
        if let Some(ver) = &info.version {
            println!("Version: {}", ver);
        }
    }

    if let Some(from) = &info.forked_from {
        println!("Forked:  {}", from);
    }
    if let Some(desc) = &info.description {
        println!("Desc:    {}", desc);
    }
    if let Some(environment) = &info.environment {
        println!();
        println!(
            "Desired environment: {}@{}",
            environment.desired.environment_id, environment.desired.revision_id
        );
        if let Some(boot) = &environment.boot {
            println!("Boot environment: {}@{}", boot.environment_id, boot.revision_id);
        }
        if let Some(policy) = &environment.live_policy {
            println!("Live policy revision: {}@{}", policy.environment_id, policy.revision_id);
        }
        if let Some(digest) = &environment.policy_digest {
            println!("Policy digest: {digest}");
        }
        if environment.pending_restart == Some(true) {
            println!("Workload changes pending restart");
        }
        if !environment.unavailable_credentials.is_empty() {
            println!(
                "Credentials unavailable to this sandbox: {}",
                environment.unavailable_credentials.join(", ")
            );
        }
    }

    let has_telemetry = info.created_at.is_some()
        || info.uptime_secs.is_some()
        || info.total_input_tokens.is_some()
        || info.total_tool_calls.is_some();
    if has_telemetry {
        println!();
        println!("Telemetry:");
        if let Some(created) = &info.created_at {
            println!("  Created:       {}", created);
        }
        if let Some(secs) = info.uptime_secs {
            println!("  Uptime:        {}", format_uptime(Some(secs)));
        }
        if let Some(inp) = info.total_input_tokens {
            println!("  Input Tokens:  {}", inp);
        }
        if let Some(out) = info.total_output_tokens {
            println!("  Output Tokens: {}", out);
        }
        if let Some(cost) = info.total_estimated_cost {
            println!("  Est. Cost:     ${:.2}", cost);
        }
        if let Some(tc) = info.total_tool_calls {
            println!("  Tool Calls:    {}", tc);
        }
        if info.total_requests.is_some() || info.allowed_requests.is_some() {
            let total = info.total_requests.unwrap_or(0);
            let allowed = info.allowed_requests.unwrap_or(0);
            let denied = info.denied_requests.unwrap_or(0);
            println!("  Requests:      {} ({} allowed, {} denied)", total, allowed, denied);
        }
        if let Some(fe) = info.total_file_events {
            println!("  File Events:   {}", fe);
        }
    }
}

pub(crate) fn print_network_list(networks: &[NetworkInfo]) {
    if networks.is_empty() {
        println!("No networks.");
        return;
    }
    println!("{:<38} {:<20} {:<18} {:<8}", "ID", "NAME", "SUBNET", "MEMBERS");
    for network in networks {
        println!(
            "{:<38} {:<20} {:<18} {:<8}",
            network.id,
            network.name,
            network.subnet,
            network.members.len()
        );
    }
}

pub(crate) fn print_network_info(network: &NetworkInfo) {
    println!("Network: {}", network.name);
    println!("ID:      {}", network.id);
    println!("Subnet:  {}", network.subnet);
    if network.members.is_empty() {
        println!("Members: none");
        return;
    }
    println!("Members:");
    for member in &network.members {
        let state = match member.state {
            capsem_api::NetworkMemberState::Declared => "declared",
            capsem_api::NetworkMemberState::Attaching => "attaching",
            capsem_api::NetworkMemberState::Ready => "ready",
            capsem_api::NetworkMemberState::Failed => "failed",
        };
        println!("  {:<38} {:<16} {}", member.vm_id, member.address, state);
    }
}

pub(crate) fn print_network_log_event(event: &NetworkLogEvent) {
    let decision = event.event["decision"]["effective"].as_str().unwrap_or("-");
    let connection = event.connection_id.as_deref().unwrap_or("-");
    println!(
        "{:<8} {:<15} {:<26} {:<8} {:<38} {}",
        event.sequence, event.timestamp_unix_ms, event.event_type, decision, connection, event.event_id
    );
}

#[cfg(test)]
mod tests;
