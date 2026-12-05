use std::ffi::{CString, c_char};

use mach2::bootstrap::{bootstrap_check_in, bootstrap_look_up, bootstrap_port};
use mach2::kern_return::KERN_SUCCESS;
use mach2::mach_port::{mach_port_deallocate, mach_port_mod_refs};
use mach2::message::{
    MACH_MSG_PORT_DESCRIPTOR, MACH_MSG_SUCCESS, MACH_MSG_TYPE_COPY_SEND, MACH_MSGH_BITS,
    MACH_MSGH_BITS_COMPLEX, MACH_RCV_MSG, MACH_RCV_TIMED_OUT, MACH_RCV_TIMEOUT,
    MACH_RCV_TRAILER_AUDIT, MACH_SEND_MSG, MACH_SEND_TIMEOUT, mach_msg, mach_msg_audit_trailer_t,
    mach_msg_body_t, mach_msg_header_t, mach_msg_port_descriptor_t, mach_msg_size_t,
};
use mach2::port::{MACH_PORT_NULL, MACH_PORT_RIGHT_RECEIVE, mach_port_t};
use mach2::traps::mach_task_self;

use crate::TabId;
use crate::surface::FRAME_SLOTS;

pub const MAX_SURFACES: usize = FRAME_SLOTS as usize;
pub const SERVICE_PREFIX: &str = "io.github.arthurdev44.paneflow.browser-surfaces";
const MESSAGE_ID: i32 = 0x5046_5350;
const SEND_TIMEOUT_MS: u32 = 1_000;
const TRAILER_AUDIT_OPTION: i32 = (MACH_RCV_TRAILER_AUDIT as i32) << 24;
const AUDIT_PID_INDEX: usize = 5;

#[derive(Clone, Copy)]
#[repr(C, packed(4))]
struct PoolData {
    tab: u64,
    generation: u64,
    surfaces: u32,
}

#[repr(C, packed(4))]
struct PoolMessage {
    header: mach_msg_header_t,
    body: mach_msg_body_t,
    ports: [mach_msg_port_descriptor_t; MAX_SURFACES],
    data: PoolData,
}

#[repr(C, packed(4))]
struct ReceivedMessage {
    message: PoolMessage,
    trailer: mach_msg_audit_trailer_t,
    spare: [u8; 64],
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReceivedPool {
    pub tab: TabId,
    pub generation: u64,
    pub sender_pid: u32,
    pub ports: Vec<mach_port_t>,
}

pub fn service_name(window_pid: u32, nonce: u64) -> String {
    format!("{SERVICE_PREFIX}.{window_pid}.{nonce:016x}")
}

pub fn is_service_name(name: &str) -> bool {
    name.strip_prefix(SERVICE_PREFIX)
        .and_then(|rest| rest.strip_prefix('.'))
        .is_some_and(|rest| {
            let mut parts = rest.split('.');
            let pid = parts.next().is_some_and(|pid| pid.parse::<u32>().is_ok());
            let nonce = parts.next().is_some_and(|nonce| {
                nonce.len() == 16 && nonce.bytes().all(|b| b.is_ascii_hexdigit())
            });
            pid && nonce && parts.next().is_none()
        })
}

fn c_name(name: &str) -> Result<CString, String> {
    if !is_service_name(name) {
        return Err(format!("{name} is not a browser surface service name"));
    }
    CString::new(name).map_err(|_| format!("{name} contains a NUL byte"))
}

pub fn release_port(port: mach_port_t) {
    if port != MACH_PORT_NULL {
        unsafe { mach_port_deallocate(mach_task_self(), port) };
    }
}

pub struct Receiver {
    port: mach_port_t,
    name: String,
}

impl Receiver {
    pub fn check_in(name: &str) -> Result<Self, String> {
        let c = c_name(name)?;
        let mut port = MACH_PORT_NULL;
        let result =
            unsafe { bootstrap_check_in(bootstrap_port, c.as_ptr() as *const c_char, &mut port) };
        if result != KERN_SUCCESS {
            return Err(format!(
                "launchd refused the browser surface service {name} (error {result})"
            ));
        }
        Ok(Self {
            port,
            name: name.to_string(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn receive(&self, timeout_ms: u32) -> Result<Option<ReceivedPool>, String> {
        let mut buffer: ReceivedMessage = unsafe { std::mem::zeroed() };
        let size = mach_msg_size_t::try_from(std::mem::size_of::<ReceivedMessage>())
            .map_err(|_| "the receive buffer is too large".to_string())?;
        let result = unsafe {
            mach_msg(
                std::ptr::addr_of_mut!(buffer.message.header),
                MACH_RCV_MSG | MACH_RCV_TIMEOUT | TRAILER_AUDIT_OPTION,
                0,
                size,
                self.port,
                timeout_ms,
                MACH_PORT_NULL,
            )
        };
        if result == MACH_RCV_TIMED_OUT {
            return Ok(None);
        }
        if result != MACH_MSG_SUCCESS {
            return Err(format!(
                "cannot receive a browser surface pool (error {result:#x})"
            ));
        }
        let header = buffer.message.header;
        let descriptors = buffer.message.body.msgh_descriptor_count as usize;
        let ports: Vec<mach_port_t> = {
            let all = buffer.message.ports;
            all.iter()
                .take(descriptors.min(MAX_SURFACES))
                .filter(|descriptor| descriptor.type_ == MACH_MSG_PORT_DESCRIPTOR as u8)
                .map(|descriptor| descriptor.name)
                .collect()
        };
        let expected = std::mem::size_of::<PoolMessage>();
        let wellformed = header.msgh_id == MESSAGE_ID
            && header.msgh_bits & MACH_MSGH_BITS_COMPLEX != 0
            && header.msgh_size as usize == expected
            && descriptors == MAX_SURFACES;
        if !wellformed {
            ports.iter().copied().for_each(release_port);
            return Err("a process sent a malformed browser surface pool".to_string());
        }
        let data = buffer.message.data;
        let surfaces = (data.surfaces as usize).min(MAX_SURFACES);
        let (kept, extra) = ports.split_at(surfaces.min(ports.len()));
        extra.iter().copied().for_each(release_port);
        let audit = buffer.trailer.msgh_audit;
        Ok(Some(ReceivedPool {
            tab: TabId(data.tab),
            generation: data.generation,
            sender_pid: audit.val[AUDIT_PID_INDEX],
            ports: kept.to_vec(),
        }))
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        unsafe {
            mach_port_mod_refs(mach_task_self(), self.port, MACH_PORT_RIGHT_RECEIVE, -1);
        }
    }
}

pub struct Sender {
    port: mach_port_t,
}

impl Sender {
    pub fn look_up(name: &str) -> Result<Self, String> {
        let c = c_name(name)?;
        let mut port = MACH_PORT_NULL;
        let result =
            unsafe { bootstrap_look_up(bootstrap_port, c.as_ptr() as *const c_char, &mut port) };
        if result != KERN_SUCCESS {
            return Err(format!(
                "the window's browser surface service {name} cannot be reached (error {result})"
            ));
        }
        Ok(Self { port })
    }

    pub fn send(
        &self,
        tab: TabId,
        generation: u64,
        surfaces: &[mach_port_t],
    ) -> Result<(), String> {
        if surfaces.len() > MAX_SURFACES {
            return Err(format!(
                "a pool of {} surfaces is over the {MAX_SURFACES} a message carries",
                surfaces.len()
            ));
        }
        let mut ports = [mach_msg_port_descriptor_t::new(MACH_PORT_NULL, MACH_MSG_TYPE_COPY_SEND);
            MAX_SURFACES];
        for (descriptor, port) in ports.iter_mut().zip(surfaces) {
            *descriptor = mach_msg_port_descriptor_t::new(*port, MACH_MSG_TYPE_COPY_SEND);
        }
        let size = mach_msg_size_t::try_from(std::mem::size_of::<PoolMessage>())
            .map_err(|_| "the pool message is too large".to_string())?;
        let mut message = PoolMessage {
            header: mach_msg_header_t {
                msgh_bits: MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0) | MACH_MSGH_BITS_COMPLEX,
                msgh_size: size,
                msgh_remote_port: self.port,
                msgh_local_port: MACH_PORT_NULL,
                msgh_voucher_port: MACH_PORT_NULL,
                msgh_id: MESSAGE_ID,
            },
            body: mach_msg_body_t {
                msgh_descriptor_count: MAX_SURFACES as mach_msg_size_t,
            },
            ports,
            data: PoolData {
                tab: tab.0,
                generation,
                surfaces: surfaces.len() as u32,
            },
        };
        let result = unsafe {
            mach_msg(
                std::ptr::addr_of_mut!(message.header),
                MACH_SEND_MSG | MACH_SEND_TIMEOUT,
                size,
                0,
                MACH_PORT_NULL,
                SEND_TIMEOUT_MS,
                MACH_PORT_NULL,
            )
        };
        if result != MACH_MSG_SUCCESS {
            return Err(format!(
                "cannot send the browser surface pool to the window (error {result:#x})"
            ));
        }
        Ok(())
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        release_port(self.port);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_name() -> String {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos() as u64)
            .unwrap_or(0);
        service_name(std::process::id(), nonce)
    }

    #[test]
    fn only_a_surface_service_name_is_checked_in_or_looked_up() {
        assert!(is_service_name(&service_name(42, 7)));
        assert!(!is_service_name("com.apple.windowserver"));
        assert!(!is_service_name(&format!("{SERVICE_PREFIX}.42")));
        assert!(!is_service_name(&format!(
            "{SERVICE_PREFIX}.42.0000000000000007.extra"
        )));
        assert!(Sender::look_up("com.apple.windowserver.active").is_err());
    }

    #[test]
    fn a_pool_reaches_the_window_with_its_ports_and_the_sender_pid() {
        let name = unique_name();
        let receiver = Receiver::check_in(&name).unwrap();
        let sender = Sender::look_up(&name).unwrap();
        let mut port = MACH_PORT_NULL;
        let allocated = unsafe {
            mach2::mach_port::mach_port_allocate(
                mach_task_self(),
                MACH_PORT_RIGHT_RECEIVE,
                &mut port,
            )
        };
        assert_eq!(allocated, KERN_SUCCESS);
        let inserted = unsafe {
            mach2::mach_port::mach_port_insert_right(
                mach_task_self(),
                port,
                port,
                mach2::message::MACH_MSG_TYPE_MAKE_SEND,
            )
        };
        assert_eq!(inserted, KERN_SUCCESS);
        sender.send(TabId(9), 4, &[port, port]).unwrap();
        let received = receiver.receive(5_000).unwrap().unwrap();
        assert_eq!(received.tab, TabId(9));
        assert_eq!(received.generation, 4);
        assert_eq!(received.sender_pid, std::process::id());
        assert_eq!(received.ports.len(), 2);
        assert!(received.ports.iter().all(|received| *received == port));
        received.ports.into_iter().for_each(release_port);
        assert_eq!(receiver.receive(10).unwrap(), None);
    }

    #[test]
    fn a_pool_larger_than_a_message_is_refused_before_sending() {
        let name = unique_name();
        let _receiver = Receiver::check_in(&name).unwrap();
        let sender = Sender::look_up(&name).unwrap();
        let ports = vec![MACH_PORT_NULL; MAX_SURFACES + 1];
        assert!(sender.send(TabId(1), 1, &ports).is_err());
    }
}
