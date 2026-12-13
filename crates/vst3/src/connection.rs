//! The link between a plugin's processor (component) and its controller.
//!
//! VST3 has the host connect the two with `IConnectionPoint`, and the plugin
//! then sends `IMessage`s over the link for as long as it lives. Formant keeps
//! the two halves on different threads and can tear them down at different
//! times, so the halves are not connected to each other directly. Each one is
//! connected to a host proxy, and the proxies pass messages on only while the
//! link is open. [`Link::close`] stops new messages, waits for a message that
//! is on its way, and disconnects both halves. Each half closes the link
//! before it shuts down, so no message reaches a half that is gone.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use vst3::Steinberg::Vst::{IConnectionPoint, IConnectionPointTrait, IMessage};
use vst3::Steinberg::{kResultFalse, kResultOk, tresult};
use vst3::{Class, ComPtr, ComWrapper};

/// How long `close` waits for a message that is on its way.
const CLOSE_WAIT: Duration = Duration::from_secs(2);

type Point = ComPtr<IConnectionPoint>;

pub(crate) struct Link {
    closed: AtomicBool,
    in_flight: AtomicUsize,
    /// Where a message from the component goes, and where one from the
    /// controller goes.
    to_controller: Mutex<Option<Point>>,
    to_component: Mutex<Option<Point>>,
    /// The two halves and the proxy each one is connected to, for `close`.
    wiring: Mutex<Option<[(Point, Point); 2]>>,
}

/// What a half sees as its peer.
struct Proxy {
    link: Arc<Link>,
    toward_controller: bool,
}

impl Class for Proxy {
    type Interfaces = (IConnectionPoint,);
}

impl IConnectionPointTrait for Proxy {
    unsafe fn connect(&self, _other: *mut IConnectionPoint) -> tresult {
        kResultOk
    }

    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        kResultOk
    }

    unsafe fn notify(&self, message: *mut IMessage) -> tresult {
        self.link.forward(self.toward_controller, message)
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Link {
    /// Connect `component` and `controller` through the host. `None` if the
    /// host objects cannot be made.
    pub(crate) unsafe fn open(component: Point, controller: Point) -> Option<Arc<Link>> {
        let link = Arc::new(Link {
            closed: AtomicBool::new(false),
            in_flight: AtomicUsize::new(0),
            to_controller: Mutex::new(Some(controller.clone())),
            to_component: Mutex::new(Some(component.clone())),
            wiring: Mutex::new(None),
        });
        let for_component =
            ComWrapper::new(Proxy { link: Arc::clone(&link), toward_controller: true }).to_com_ptr::<IConnectionPoint>()?;
        let for_controller =
            ComWrapper::new(Proxy { link: Arc::clone(&link), toward_controller: false }).to_com_ptr::<IConnectionPoint>()?;
        // Stored first: a plugin can send a message from inside `connect`.
        *lock(&link.wiring) = Some([(component.clone(), for_component.clone()), (controller.clone(), for_controller.clone())]);
        component.connect(for_component.as_ptr());
        controller.connect(for_controller.as_ptr());
        Some(link)
    }

    unsafe fn forward(&self, toward_controller: bool, message: *mut IMessage) -> tresult {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let result = if self.closed.load(Ordering::SeqCst) {
            kResultFalse
        } else {
            // The lock is not held for the call: the target can answer with
            // a message of its own from inside `notify`.
            let target = lock(if toward_controller { &self.to_controller } else { &self.to_component }).clone();
            match target {
                Some(target) => target.notify(message),
                None => kResultFalse,
            }
        };
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        result
    }

    /// Stop the link and disconnect both halves. Safe to call more than one
    /// time and from each of the two threads; only the first call does work.
    pub(crate) fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let start = Instant::now();
        while self.in_flight.load(Ordering::SeqCst) != 0 && start.elapsed() < CLOSE_WAIT {
            std::thread::sleep(Duration::from_millis(1));
        }
        let targets = (lock(&self.to_controller).take(), lock(&self.to_component).take());
        let wiring = lock(&self.wiring).take();
        if let Some(pairs) = wiring {
            for (half, proxy) in &pairs {
                // SAFETY: both pointers are held alive by `pairs`.
                unsafe {
                    half.disconnect(proxy.as_ptr());
                }
            }
        }
        // Released with no lock held: a release can run plugin code.
        drop(targets);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI32;

    /// A stand-in for one half of a plugin: counts what it gets.
    struct Half {
        got: Arc<AtomicI32>,
        peers: Arc<AtomicI32>,
    }

    impl Class for Half {
        type Interfaces = (IConnectionPoint,);
    }

    impl IConnectionPointTrait for Half {
        unsafe fn connect(&self, _other: *mut IConnectionPoint) -> tresult {
            self.peers.fetch_add(1, Ordering::SeqCst);
            kResultOk
        }
        unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
            self.peers.fetch_sub(1, Ordering::SeqCst);
            kResultOk
        }
        unsafe fn notify(&self, _message: *mut IMessage) -> tresult {
            self.got.fetch_add(1, Ordering::SeqCst);
            kResultOk
        }
    }

    #[test]
    fn messages_pass_until_the_link_is_closed() {
        let (comp_got, ctrl_got, peers) = (Arc::new(AtomicI32::new(0)), Arc::new(AtomicI32::new(0)), Arc::new(AtomicI32::new(0)));
        let half = |got: &Arc<AtomicI32>| {
            ComWrapper::new(Half { got: Arc::clone(got), peers: Arc::clone(&peers) }).to_com_ptr::<IConnectionPoint>().unwrap()
        };
        // SAFETY: the halves are live host objects; the message is not read.
        unsafe {
            let link = Link::open(half(&comp_got), half(&ctrl_got)).unwrap();
            assert_eq!(peers.load(Ordering::SeqCst), 2);
            let message = crate::message::new_message().unwrap();

            assert_eq!(link.forward(true, message.as_ptr()), kResultOk);
            assert_eq!(link.forward(true, message.as_ptr()), kResultOk);
            assert_eq!(link.forward(false, message.as_ptr()), kResultOk);
            assert_eq!((comp_got.load(Ordering::SeqCst), ctrl_got.load(Ordering::SeqCst)), (1, 2));

            link.close();
            link.close();
            assert_eq!(peers.load(Ordering::SeqCst), 0);
            assert_eq!(link.forward(true, message.as_ptr()), kResultFalse);
            assert_eq!(ctrl_got.load(Ordering::SeqCst), 2);
            // Nothing but this test holds the link now: the proxies are gone.
            assert_eq!(Arc::strong_count(&link), 1);
        }
    }
}
