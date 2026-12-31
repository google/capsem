//! Reads that wait for the host disk must not hold up the share.
//!
//! Holding the pool's job queue stands in for a disk that has not answered.

use super::read_pool::MAX_READS;
use super::tests::{make_header, temp_share, test_processor};
use super::*;
use crate::hypervisor::kvm::memory::{GuestMemory, RAM_BASE};
use crate::hypervisor::kvm::virtio_queue::{VirtqDesc, VRING_DESC_F_NEXT, VRING_DESC_F_WRITE};

const HEADER_LEN: usize = std::mem::size_of::<FuseOutHeader>();
const REPLY: u64 = 0x4000;
const USED_IDX: u64 = 0x202;

struct Share {
    dir: PathBuf,
    mem: GuestMemory,
    queue: VirtQueue,
    reads: ReadPool,
    inbox: WorkerInbox,
}

fn share(name: &str) -> Share {
    let dir = temp_share(name);
    std::fs::write(dir.join("f"), b"from the disk").unwrap();
    let mem = GuestMemory::new(1024 * 1024).unwrap();
    let memref = mem.clone_ref(RAM_BASE);
    let queue = VirtQueue::new(memref.clone(), RAM_BASE, RAM_BASE + 0x100, RAM_BASE + 0x200, 8);
    let inbox = WorkerInbox::new(mpsc::channel(), PendingNotifies::default());
    Share {
        dir,
        mem,
        queue,
        reads: ReadPool::new(memref, inbox.tx.clone()),
        inbox,
    }
}

impl Share {
    fn read(&self, unique: u64) -> UncachedRead {
        UncachedRead {
            file: std::fs::File::open(self.dir.join("f")).unwrap(),
            offset: 5,
            size: 4096,
            unique,
        }
    }

    fn used(&self) -> u16 {
        let mut idx = [0u8; 2];
        self.mem.read_at(USED_IDX, &mut idx).unwrap();
        u16::from_le_bytes(idx)
    }

    fn reply(&self, at: u64) -> (FuseOutHeader, Vec<u8>) {
        let mut bytes = vec![0u8; HEADER_LEN + 8];
        self.mem.read_at(at, &mut bytes).unwrap();
        (fuse::read_struct(&bytes).unwrap(), bytes[HEADER_LEN..].to_vec())
    }
}

fn reply_chain(addr: u64) -> DescriptorChain {
    DescriptorChain {
        head: 3,
        descriptors: vec![VirtqDesc {
            addr,
            len: 8192,
            flags: VRING_DESC_F_WRITE,
            next: 0,
        }],
    }
}

#[test]
fn other_requests_are_answered_while_a_read_waits() {
    let mut share = share("read-pool-overlap");
    let mut proc = test_processor(&share.dir);
    let pending = Arc::clone(&share.reads.pending);
    let disk = pending.lock().unwrap();
    let read = share.read(7);
    assert!(share.reads.has_room());
    share.reads.submit(read, reply_chain(RAM_BASE + REPLY));

    // GETATTR of the root, with room for its reply at 0x3000.
    let request = make_header(FUSE_GETATTR, 1, 8);
    share.mem.write_at(0x2000, fuse::as_bytes(&request)).unwrap();
    for (index, addr, len, flags) in [
        (
            0u64,
            0x2000u64,
            std::mem::size_of::<FuseInHeader>() as u32,
            VRING_DESC_F_NEXT,
        ),
        (1, 0x3000, 4096, VRING_DESC_F_WRITE),
    ] {
        let mut desc = [0u8; 16];
        desc[0..8].copy_from_slice(&(RAM_BASE + addr).to_le_bytes());
        desc[8..12].copy_from_slice(&len.to_le_bytes());
        desc[12..14].copy_from_slice(&flags.to_le_bytes());
        desc[14..16].copy_from_slice(&1u16.to_le_bytes());
        share.mem.write_at(index * 16, &desc).unwrap();
    }
    share.mem.write_at(0x102, &1u16.to_le_bytes()).unwrap();
    let memref = share.mem.clone_ref(RAM_BASE);
    let mut buffers = IoBuffers::default();
    drain_request_queue(&mut proc, &mut share.queue, &memref, &mut buffers, &mut share.reads);

    let (attributes, _) = share.reply(0x3000);
    assert_eq!((attributes.unique, attributes.error, share.used()), (8, 0, 1));
    assert!(!share.reads.is_idle(), "the read is still waiting");

    drop(disk);
    finish_reads(&mut share.reads, &share.inbox, &mut share.queue);
    let (header, data) = share.reply(REPLY);
    assert_eq!((header.unique, header.error, header.len), (7, 0, HEADER_LEN as u32 + 8));
    assert_eq!(data, b"the disk");
    assert_eq!(share.used(), 2);
}

/// Each waiting read holds a descriptor and up to a mebibyte on the host.
#[test]
fn reads_in_flight_are_bounded_and_all_answered() {
    let mut share = share("read-pool-bound");
    let pending = Arc::clone(&share.reads.pending);
    let disk = pending.lock().unwrap();
    let mut accepted = 0;
    while share.reads.has_room() {
        let read = share.read(accepted);
        share.reads.submit(read, reply_chain(RAM_BASE + REPLY));
        accepted += 1;
    }
    assert_eq!(accepted, MAX_READS as u64);

    drop(disk);
    finish_reads(&mut share.reads, &share.inbox, &mut share.queue);
    assert_eq!(share.used(), MAX_READS as u16);
    assert!(share.reads.has_room());
}

#[test]
fn a_reply_buffer_outside_guest_memory_is_not_written() {
    let mut share = share("read-pool-escape");
    let read = share.read(9);
    assert!(share.reads.has_room());
    share.reads.submit(read, reply_chain(RAM_BASE + 1024 * 1024 - 16));
    let Ok(WorkerCommand::ReadDone { head, written }) = share.inbox.recv() else {
        panic!("the read was not reported");
    };
    assert_eq!((head, written), (3, 0));
}

/// The device sends no second kick while it believes one is waiting, so one
/// that is lost here would stop the share for good.
#[test]
fn a_kick_during_the_last_reads_is_served_after_them() {
    let mut share = share("read-pool-kick");
    let pending = Arc::clone(&share.reads.pending);
    let disk = pending.lock().unwrap();
    let read = share.read(7);
    assert!(share.reads.has_room());
    share.reads.submit(read, reply_chain(RAM_BASE + REPLY));
    share.inbox.pending[1].store(true, Ordering::SeqCst);
    share.inbox.tx.send(WorkerCommand::Notify(1)).unwrap();

    drop(disk);
    finish_reads(&mut share.reads, &share.inbox, &mut share.queue);
    assert_eq!(share.used(), 1);
    assert!(!share.inbox.pending[1].load(Ordering::SeqCst), "the next kick is sent");
    assert!(matches!(share.inbox.rx.try_recv(), Ok(WorkerCommand::Notify(1))));
}
