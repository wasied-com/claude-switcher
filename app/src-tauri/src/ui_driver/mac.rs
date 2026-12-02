//! macOS driver of the sign-in screen: the Accessibility API, in this process (no helper, no AppleScript). The user
//! grants "Accessibility" to this app once; `LoginUi::ready` asks for it before anything is touched. The recipe is
//! `recipe.rs`; this file is the real `AxTree` over `AXUIElement` and the keyboard and mouse events.

use std::cell::RefCell;
use std::ffi::c_void;
use std::process::Command;
use std::time::{Duration, Instant};

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFGetTypeID, CFRelease, CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};

use claude_session::{LoginUi, UiError};

use super::recipe::{parse_main_pid, AxTree, Node, Recipe, Timing};

type AxElement = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CgSize {
    width: f64,
    height: f64,
}

const AX_VALUE_CG_POINT: u32 = 1;
const AX_VALUE_CG_SIZE: u32 = 2;
const MOUSE_MOVED: u32 = 5;
const LEFT_DOWN: u32 = 1;
const LEFT_UP: u32 = 2;
/// Deepest and widest the tree walk goes (the Electron tree of the sign-in page is a few hundred elements).
const MAX_DEPTH: usize = 60;
const MAX_NODES: usize = 30_000;
const MAX_REGISTRY: usize = 200_000;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> AxElement;
    fn AXUIElementCreateSystemWide() -> AxElement;
    fn AXUIElementCopyMultipleAttributeValues(
        element: AxElement,
        attributes: CFArrayRef,
        options: u32,
        values: *mut CFArrayRef,
    ) -> i32;
    fn AXUIElementCopyAttributeValue(element: AxElement, attribute: CFStringRef, value: *mut CFTypeRef) -> i32;
    fn AXUIElementSetAttributeValue(element: AxElement, attribute: CFStringRef, value: CFTypeRef) -> i32;
    fn AXUIElementPerformAction(element: AxElement, action: CFStringRef) -> i32;
    fn AXUIElementSetMessagingTimeout(element: AxElement, seconds: f32) -> i32;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> u8;
    fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> *mut c_void;
    fn CGEventCreateMouseEvent(source: *const c_void, kind: u32, position: CgPoint, button: u32) -> *mut c_void;
    fn CGEventPostToPid(pid: i32, event: *mut c_void);
    fn CGEventPost(tap: u32, event: *mut c_void);
}

/// Whether this app may drive other applications; with `prompt`, shows the system dialog the first time.
fn trusted(prompt: bool) -> bool {
    let key = CFString::new("AXTrustedCheckOptionPrompt");
    let value = if prompt {
        CFBoolean::true_value()
    } else {
        CFBoolean::false_value()
    };
    let options = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), value.as_CFType())]);
    // SAFETY: `options` is a valid CFDictionary for the duration of the call.
    unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) != 0 }
}

fn find_pid() -> Option<i32> {
    let out = Command::new("/bin/ps").args(["-axo", "pid=,comm="]).output().ok()?;
    parse_main_pid(&String::from_utf8_lossy(&out.stdout))
}

fn string_of(value: &CFType) -> Option<String> {
    // SAFETY: only reads the type id of a valid CFType.
    if unsafe { CFGetTypeID(value.as_CFTypeRef()) } != CFString::type_id() {
        return None;
    }
    // SAFETY: the type id says it is a CFString; the get rule retains it for the wrapper's lifetime.
    Some(unsafe { CFString::wrap_under_get_rule(value.as_CFTypeRef() as CFStringRef) }.to_string())
}

/// The accessibility tree of the running Claude app.
struct MacTree {
    pid: i32,
    app: CFType,
    attributes: CFArray<CFString>,
    /// Elements handed out as `Node::handle` (index). Dropped with the tree.
    registry: RefCell<Vec<CFType>>,
}

impl MacTree {
    /// Attaches to the main process of Claude, waiting for it to be there (it was just launched).
    fn attach(wait: Duration) -> Result<MacTree, UiError> {
        if !trusted(false) {
            return Err(UiError::AccessDenied("accessibility permission missing".into()));
        }
        let end = Instant::now() + wait;
        let pid = loop {
            if let Some(pid) = find_pid() {
                break pid;
            }
            if Instant::now() >= end {
                return Err(UiError::NotFound("Claude is not running".into()));
            }
            std::thread::sleep(Duration::from_millis(500));
        };
        // SAFETY: plain constructors; the results follow the create rule and are owned by the wrappers.
        let app = unsafe { CFType::wrap_under_create_rule(AXUIElementCreateApplication(pid)) };
        unsafe {
            AXUIElementSetMessagingTimeout(app.as_CFTypeRef(), 5.0);
            let system = CFType::wrap_under_create_rule(AXUIElementCreateSystemWide());
            AXUIElementSetMessagingTimeout(system.as_CFTypeRef(), 5.0);
        }
        let tree = MacTree {
            pid,
            app,
            attributes: CFArray::from_CFTypes(&[
                CFString::new("AXRole"),
                CFString::new("AXTitle"),
                CFString::new("AXDescription"),
                CFString::new("AXValue"),
                CFString::new("AXChildren"),
            ]),
            registry: RefCell::new(Vec::new()),
        };
        // Electron builds its accessibility tree on demand: this wakes it up.
        tree.set_app_flag("AXManualAccessibility");
        tree.set_app_flag("AXEnhancedUserInterface");
        Ok(tree)
    }

    fn set_app_flag(&self, name: &str) -> bool {
        self.set(&self.app, name, CFBoolean::true_value().as_CFTypeRef())
    }

    fn set(&self, element: &CFType, attribute: &str, value: CFTypeRef) -> bool {
        let name = CFString::new(attribute);
        // SAFETY: valid element and attribute name; `value` is a live CF object owned by the caller.
        unsafe { AXUIElementSetAttributeValue(element.as_CFTypeRef(), name.as_concrete_TypeRef(), value) == 0 }
    }

    fn attribute(&self, element: &CFType, attribute: &str) -> Option<CFType> {
        let name = CFString::new(attribute);
        let mut out: CFTypeRef = std::ptr::null();
        // SAFETY: out-parameter written by the call; on success it is a +1 reference (create rule).
        let err =
            unsafe { AXUIElementCopyAttributeValue(element.as_CFTypeRef(), name.as_concrete_TypeRef(), &mut out) };
        (err == 0 && !out.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(out) })
    }

    fn element(&self, handle: usize) -> Option<CFType> {
        self.registry.borrow().get(handle).cloned()
    }

    fn frame(&self, element: &CFType) -> Option<(f64, f64, f64, f64)> {
        let pos = self.attribute(element, "AXPosition")?;
        let size = self.attribute(element, "AXSize")?;
        let mut p = CgPoint::default();
        let mut s = CgSize::default();
        // SAFETY: AXValue objects of the right kinds, out-pointers to matching `repr(C)` structs.
        let ok = unsafe {
            AXValueGetValue(pos.as_CFTypeRef(), AX_VALUE_CG_POINT, (&mut p as *mut CgPoint).cast()) != 0
                && AXValueGetValue(size.as_CFTypeRef(), AX_VALUE_CG_SIZE, (&mut s as *mut CgSize).cast()) != 0
        };
        ok.then_some((p.x, p.y, s.width, s.height))
    }

    fn post_key(&self, code: u16) {
        for down in [true, false] {
            // SAFETY: the event is created, posted to the app's process and released here.
            unsafe {
                let ev = CGEventCreateKeyboardEvent(std::ptr::null(), code, down);
                if !ev.is_null() {
                    CGEventPostToPid(self.pid, ev);
                    CFRelease(ev as CFTypeRef);
                }
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

impl AxTree for MacTree {
    fn nodes(&self, role: &str) -> Vec<Node> {
        let mut found = Vec::new();
        let mut queue: Vec<(CFType, usize)> = vec![(self.app.clone(), 0)];
        let mut seen = 0usize;
        while let Some((element, depth)) = queue.pop() {
            seen += 1;
            if seen > MAX_NODES {
                break;
            }
            let mut out: CFArrayRef = std::ptr::null();
            // SAFETY: out-parameter written by the call (create rule); options 0 = keep going on a missing attribute.
            let err = unsafe {
                AXUIElementCopyMultipleAttributeValues(
                    element.as_CFTypeRef(),
                    self.attributes.as_concrete_TypeRef(),
                    0,
                    &mut out,
                )
            };
            if err != 0 || out.is_null() {
                continue;
            }
            // SAFETY: a +1 CFArray returned by the call above.
            let values: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(out) };
            let text = |i: isize| values.get(i).and_then(|v| string_of(&v)).unwrap_or_default();
            if text(0) == role {
                let mut registry = self.registry.borrow_mut();
                if registry.len() >= MAX_REGISTRY {
                    registry.clear();
                }
                registry.push(element.clone());
                let handle = registry.len() - 1;
                drop(registry);
                found.push(Node {
                    handle,
                    title: text(1),
                    desc: text(2),
                    value: text(3),
                    frame: if role == super::recipe::BUTTON {
                        self.frame(&element)
                    } else {
                        None
                    },
                });
            }
            if depth < MAX_DEPTH {
                if let Some(children) = values.get(4) {
                    // SAFETY: type id checked before the cast; the get rule retains the array.
                    if unsafe { CFGetTypeID(children.as_CFTypeRef()) } == CFArray::<CFType>::type_id() {
                        let kids: CFArray<CFType> =
                            unsafe { CFArray::wrap_under_get_rule(children.as_CFTypeRef() as CFArrayRef) };
                        // Reverse order so that the stack pops them in reading order.
                        let items: Vec<CFType> = kids.iter().map(|k| (*k).clone()).collect();
                        for kid in items.into_iter().rev() {
                            queue.push((kid, depth + 1));
                        }
                    }
                }
            }
        }
        found
    }

    fn set_value(&self, node: &Node, value: &str) -> bool {
        let Some(el) = self.element(node.handle) else {
            return false;
        };
        let text = CFString::new(value);
        self.set(&el, "AXValue", text.as_CFTypeRef())
    }

    fn value(&self, node: &Node) -> Option<String> {
        let el = self.element(node.handle)?;
        string_of(&self.attribute(&el, "AXValue")?)
    }

    fn press(&self, node: &Node) -> bool {
        let Some(el) = self.element(node.handle) else {
            return false;
        };
        let action = CFString::new("AXPress");
        // SAFETY: valid element and action name.
        unsafe { AXUIElementPerformAction(el.as_CFTypeRef(), action.as_concrete_TypeRef()) == 0 }
    }

    fn focus(&self, node: &Node) -> bool {
        let Some(el) = self.element(node.handle) else {
            return false;
        };
        self.set(&el, "AXFocused", CFBoolean::true_value().as_CFTypeRef())
    }

    fn key(&self, code: u16) {
        self.post_key(code);
    }

    fn click_at(&self, x: f64, y: f64) {
        let at = CgPoint { x, y };
        for kind in [MOUSE_MOVED, LEFT_DOWN, LEFT_UP] {
            // SAFETY: the event is created, posted and released here.
            unsafe {
                let ev = CGEventCreateMouseEvent(std::ptr::null(), kind, at, 0);
                if !ev.is_null() {
                    CGEventPost(0, ev);
                    CFRelease(ev as CFTypeRef);
                }
            }
            std::thread::sleep(Duration::from_millis(120));
        }
    }

    fn raise(&self) {
        self.set(&self.app, "AXFrontmost", CFBoolean::true_value().as_CFTypeRef());
    }
}

/// The macOS `LoginUi`: nothing is held between calls (each attaches to the app as it is).
#[derive(Default)]
pub struct MacUi;

impl MacUi {
    pub fn new() -> Self {
        MacUi
    }
}

impl LoginUi for MacUi {
    fn ready(&self) -> Result<(), UiError> {
        if trusted(true) {
            Ok(())
        } else {
            Err(UiError::AccessDenied("accessibility permission missing".into()))
        }
    }

    fn submit_email(&self, email: &str) -> Result<(), UiError> {
        let tree = MacTree::attach(Duration::from_secs(60))?;
        Recipe::new(&tree, Timing::default()).submit_email(email)
    }

    fn submit_code(&self, code: &str) -> Result<(), UiError> {
        let tree = MacTree::attach(Duration::from_secs(10))?;
        Recipe::new(&tree, Timing::default()).submit_code(code)
    }
}
