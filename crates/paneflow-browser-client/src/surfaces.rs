use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use objc2_core_foundation::CFRetained;
use objc2_io_surface::IOSurfaceRef;
use paneflow_browser_proto::TabId;
use paneflow_browser_proto::surface_port::{ReceivedPool, Receiver, release_port, service_name};

const RECEIVE_SLICE_MS: u32 = 500;
const KEPT_POOLS: usize = 16;
pub const POOL_ARRIVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub struct SurfaceHandle(CFRetained<IOSurfaceRef>);

unsafe impl Send for SurfaceHandle {}
unsafe impl Sync for SurfaceHandle {}

impl SurfaceHandle {
    pub fn surface(&self) -> &IOSurfaceRef {
        &self.0
    }

    #[cfg(test)]
    pub fn for_test(width: usize, height: usize) -> Self {
        use objc2_core_foundation::{CFDictionary, CFNumber, CFString};
        let keys = [
            CFString::from_static_str("IOSurfaceWidth"),
            CFString::from_static_str("IOSurfaceHeight"),
            CFString::from_static_str("IOSurfaceBytesPerElement"),
        ];
        let values = [
            CFNumber::new_isize(width as isize),
            CFNumber::new_isize(height as isize),
            CFNumber::new_isize(4),
        ];
        let key_refs: Vec<&CFString> = keys.iter().map(|key| &**key).collect();
        let value_refs: Vec<&CFNumber> = values.iter().map(|value| &**value).collect();
        let properties = CFDictionary::from_slices(&key_refs, &value_refs);
        let surface = unsafe { IOSurfaceRef::new(properties.as_opaque()) }.unwrap();
        Self(surface)
    }
}

type PoolKey = (u32, TabId, u64);

#[derive(Default)]
struct Pools {
    arrived: HashMap<PoolKey, Vec<SurfaceHandle>>,
    order: VecDeque<PoolKey>,
}

pub struct SurfaceInbox {
    name: String,
    pools: Mutex<Pools>,
    ready: Condvar,
}

impl SurfaceInbox {
    pub fn name(&self) -> &str {
        &self.name
    }

    fn adopt(&self, pool: ReceivedPool) {
        let mut surfaces = Vec::with_capacity(pool.ports.len());
        let mut complete = true;
        for port in pool.ports {
            match IOSurfaceRef::lookup_from_mach_port(port) {
                Some(surface) => surfaces.push(SurfaceHandle(surface)),
                None => complete = false,
            }
            release_port(port);
        }
        if !complete {
            surfaces.clear();
        }
        let key = (pool.sender_pid, pool.tab, pool.generation);
        let mut pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        pools.order.retain(|kept| *kept != key);
        pools.order.push_back(key);
        pools.arrived.insert(key, surfaces);
        while pools.order.len() > KEPT_POOLS {
            if let Some(oldest) = pools.order.pop_front() {
                pools.arrived.remove(&oldest);
            }
        }
        drop(pools);
        self.ready.notify_all();
    }

    pub fn take(
        &self,
        tab: TabId,
        generation: u64,
        host_pid: u32,
        timeout: Duration,
    ) -> Result<Vec<SurfaceHandle>, String> {
        let key = (host_pid, tab, generation);
        let deadline = Instant::now() + timeout;
        let mut pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(surfaces) = pools.arrived.remove(&key) {
                pools.order.retain(|kept| *kept != key);
                if surfaces.is_empty() {
                    return Err("macOS could not open the shared page surfaces".to_string());
                }
                return Ok(surfaces);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err("the GPU page surfaces did not reach the window".to_string());
            }
            pools = self
                .ready
                .wait_timeout(pools, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

fn nonce() -> u64 {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0),
    );
    hasher.finish()
}

fn start() -> Result<Arc<SurfaceInbox>, String> {
    let name = service_name(std::process::id(), nonce());
    let receiver = Receiver::check_in(&name)?;
    let inbox = Arc::new(SurfaceInbox {
        name,
        pools: Mutex::new(Pools::default()),
        ready: Condvar::new(),
    });
    let shared = Arc::clone(&inbox);
    std::thread::Builder::new()
        .name("browser-surfaces".to_string())
        .spawn(move || {
            loop {
                match receiver.receive(RECEIVE_SLICE_MS) {
                    Ok(Some(pool)) => shared.adopt(pool),
                    Ok(None) => {}
                    Err(reason) => log::warn!("browser surfaces: {reason}"),
                }
            }
        })
        .map_err(|error| format!("cannot start the browser surface receiver: {error}"))?;
    Ok(inbox)
}

pub fn inbox() -> Result<Arc<SurfaceInbox>, String> {
    static INBOX: OnceLock<Result<Arc<SurfaceInbox>, String>> = OnceLock::new();
    INBOX.get_or_init(start).clone()
}

#[cfg(test)]
mod tests {
    use paneflow_browser_proto::surface_port::Sender;

    use super::*;

    fn send(inbox: &SurfaceInbox, tab: TabId, generation: u64, surfaces: &[SurfaceHandle]) {
        let sender = Sender::look_up(inbox.name()).unwrap();
        let ports: Vec<u32> = surfaces
            .iter()
            .map(|surface| surface.surface().create_mach_port())
            .collect();
        sender.send(tab, generation, &ports).unwrap();
        ports.into_iter().for_each(release_port);
    }

    #[test]
    fn a_pool_from_the_engine_reaches_the_window_as_the_same_surfaces() {
        let inbox = inbox().unwrap();
        let made: Vec<SurfaceHandle> = (0..3).map(|_| SurfaceHandle::for_test(4, 4)).collect();
        send(&inbox, TabId(7), 2, &made);
        let taken = inbox
            .take(TabId(7), 2, std::process::id(), POOL_ARRIVAL)
            .unwrap();
        assert_eq!(taken.len(), 3);
        for (sent, received) in made.iter().zip(&taken) {
            assert_eq!(sent.surface().id(), received.surface().id());
        }
    }

    #[test]
    fn a_pool_from_another_process_never_reaches_the_engine_s_tab() {
        let inbox = inbox().unwrap();
        send(&inbox, TabId(8), 1, &[SurfaceHandle::for_test(2, 2)]);
        let refused = inbox
            .take(
                TabId(8),
                1,
                std::process::id() + 1,
                Duration::from_millis(200),
            )
            .unwrap_err();
        assert!(refused.contains("did not reach the window"), "{refused}");
        let own = inbox.take(TabId(8), 1, std::process::id(), POOL_ARRIVAL);
        assert_eq!(own.unwrap().len(), 1);
    }

    #[test]
    fn a_pool_that_never_arrives_times_out() {
        let inbox = inbox().unwrap();
        let missing = inbox
            .take(TabId(9), 1, std::process::id(), Duration::from_millis(50))
            .unwrap_err();
        assert!(missing.contains("did not reach the window"), "{missing}");
    }
}
