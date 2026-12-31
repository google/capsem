//! The block of host vsock ports, and with it the guest CID, that one VM gets.

use super::*;

pub(crate) fn bind_vsock_listeners_for_vm(logical_ports: &[u32], seed: u32) -> Result<BoundVsockListeners> {
    if logical_ports.is_empty() {
        return Ok(BoundVsockListeners {
            offset: 0,
            guest_cid: MIN_GUEST_CID,
            listeners: Vec::new(),
        });
    }

    let start = seed % VSOCK_PORT_BLOCK_COUNT;
    let mut last_addr_in_use = None;
    for attempt in 0..VSOCK_PORT_BLOCK_COUNT {
        let block = (start + attempt) % VSOCK_PORT_BLOCK_COUNT;
        let offset = VSOCK_PORT_BLOCK_BASE_OFFSET + block * VSOCK_PORT_BLOCK_SIZE;
        match try_bind_vsock_port_block(logical_ports, offset) {
            Ok(listeners) => {
                let guest_cid = MIN_GUEST_CID + block;
                info!(
                    offset,
                    guest_cid,
                    ports = ?logical_ports,
                    "allocated KVM vsock port block"
                );
                return Ok(BoundVsockListeners {
                    offset,
                    guest_cid,
                    listeners,
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                last_addr_in_use = Some(error);
            }
            Err(error) => {
                bail!("bind KVM vsock port block: {error}");
            }
        }
    }

    let detail = last_addr_in_use
        .map(|error| error.to_string())
        .unwrap_or_else(|| "all candidate port blocks exhausted".to_string());
    bail!("no free KVM vsock port block found: {detail}")
}

fn try_bind_vsock_port_block(logical_ports: &[u32], offset: u32) -> std::io::Result<Vec<BoundVsockListener>> {
    let mut listeners = Vec::with_capacity(logical_ports.len());
    for &logical_port in logical_ports {
        let physical_port = physical_vsock_port(logical_port, offset)?;
        let sock = bind_vsock_listener_socket(physical_port)?;
        listeners.push(BoundVsockListener {
            logical_port,
            physical_port,
            sock,
        });
    }
    Ok(listeners)
}

pub(super) fn physical_vsock_port(logical_port: u32, offset: u32) -> std::io::Result<u32> {
    let physical_port = logical_port
        .checked_add(offset)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "vsock port overflow"))?;
    if physical_port > u32::from(u16::MAX) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "vsock port exceeds u16 range",
        ));
    }
    Ok(physical_port)
}
