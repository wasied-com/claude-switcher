//! The sign-in recipe of macOS, written against a tiny accessibility tree (`AxTree`) so that it is tested with a fake
//! screen on any OS. The real tree (`mac::MacTree`) speaks the Accessibility API; the recipe is the proven one of the
//! `claude-account-switch` skill (`app-mac.py`): the buttons of the sign-in page are web content and answer no
//! `AXPress`, so each press falls back to focus + Space, focus + Return, then a real mouse click; the address is set
//! as the field's value and read back; the code field only shows up a few seconds after the "mail sent" sentence.
//!
//! This module holds no secret and logs nothing: the address and the code only travel into `AxTree::set_value`.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::time::{Duration, Instant};

use claude_session::UiError;

/// An element of the tree, as read at one moment. `handle` is only meaningful for the tree that gave it.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub handle: usize,
    pub title: String,
    pub desc: String,
    pub value: String,
    /// x, y, width, height on the screen (buttons only).
    pub frame: Option<(f64, f64, f64, f64)>,
}

impl Node {
    /// What the person reads: the title, else the description.
    pub fn label(&self) -> &str {
        if self.title.trim().is_empty() {
            self.desc.trim()
        } else {
            self.title.trim()
        }
    }

    fn matches(&self, label: &str) -> bool {
        let want = label.to_lowercase();
        self.title.to_lowercase().contains(&want) || self.desc.to_lowercase().contains(&want)
    }
}

/// The main process of Claude Desktop in the output of `ps -axo pid=,comm=` (the helpers have longer names).
pub fn parse_main_pid(ps_output: &str) -> Option<i32> {
    ps_output.lines().find_map(|line| {
        let line = line.trim_start();
        let (pid, comm) = line.split_once(char::is_whitespace)?;
        comm.trim()
            .ends_with("/Claude.app/Contents/MacOS/Claude")
            .then(|| pid.parse().ok())
            .flatten()
    })
}

pub const BUTTON: &str = "AXButton";
pub const TEXT_FIELD: &str = "AXTextField";
pub const STATIC_TEXT: &str = "AXStaticText";

pub const KEY_RETURN: u16 = 36;
pub const KEY_SPACE: u16 = 49;

/// The accessibility tree of the Claude app and the ways to act on it.
pub trait AxTree {
    /// Every element with this role, in the current tree (the tree is read again at each call).
    fn nodes(&self, role: &str) -> Vec<Node>;
    fn set_value(&self, node: &Node, value: &str) -> bool;
    fn value(&self, node: &Node) -> Option<String>;
    /// `AXPress`; false when the element does not support it (the sign-in buttons do not).
    fn press(&self, node: &Node) -> bool;
    fn focus(&self, node: &Node) -> bool;
    /// A key typed into the focused element of the app.
    fn key(&self, code: u16);
    /// A real mouse click at screen coordinates.
    fn click_at(&self, x: f64, y: f64);
    /// Brings the app window to the front.
    fn raise(&self);
}

/// Waits and pauses of the recipe (shortened in tests).
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub screen: Duration,
    pub field: Duration,
    pub sent: Duration,
    pub sent_after_button: Duration,
    pub code_field: Duration,
    pub press_done: Duration,
    pub fallback_done: Duration,
    pub poll: Duration,
    pub settle: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            screen: Duration::from_secs(60),
            field: Duration::from_secs(30),
            sent: Duration::from_secs(12),
            sent_after_button: Duration::from_secs(20),
            code_field: Duration::from_secs(30),
            press_done: Duration::from_secs(4),
            fallback_done: Duration::from_secs(5),
            poll: Duration::from_millis(700),
            settle: Duration::from_millis(300),
        }
    }
}

const SENT_SENTENCES: [&str; 4] = ["lien envoy", "cliquez sur le lien", "sent you", "check your email"];
const CAPTCHA_SENTENCES: [&str; 3] = ["captcha", "je ne suis pas un robot", "verify you are human"];

pub struct Recipe<'a, T: AxTree> {
    tree: &'a T,
    timing: Timing,
}

impl<'a, T: AxTree> Recipe<'a, T> {
    pub fn new(tree: &'a T, timing: Timing) -> Self {
        Recipe { tree, timing }
    }

    fn pause(&self, d: Duration) {
        std::thread::sleep(d);
    }

    /// Polls `check` until it gives something, at most `limit`.
    fn wait<R>(&self, limit: Duration, mut check: impl FnMut() -> Option<R>) -> Option<R> {
        let end = Instant::now() + limit;
        loop {
            if let Some(r) = check() {
                return Some(r);
            }
            if Instant::now() >= end {
                return None;
            }
            self.pause(self.timing.poll.min(limit));
        }
    }

    fn find(&self, role: &str, label: &str) -> Option<Node> {
        self.tree.nodes(role).into_iter().find(|n| n.matches(label))
    }

    fn captcha(&self) -> bool {
        self.tree.nodes(STATIC_TEXT).iter().any(|n| {
            let t = format!("{} {} {}", n.title, n.desc, n.value).to_lowercase();
            CAPTCHA_SENTENCES.iter().any(|s| t.contains(s))
        })
    }

    /// The "mail sent" screen: the sentence, or the code field already there.
    fn sent(&self) -> bool {
        if self.find(TEXT_FIELD, "Code de connexion").is_some() {
            return true;
        }
        self.tree.nodes(STATIC_TEXT).iter().any(|n| {
            let t = format!("{} {} {}", n.title, n.desc, n.value).to_lowercase();
            SENT_SENTENCES.iter().any(|s| t.contains(s))
        })
    }

    fn code_field(&self) -> Option<Node> {
        self.tree
            .nodes(TEXT_FIELD)
            .into_iter()
            .find(|n| n.label().to_lowercase().contains("code"))
    }

    /// Presses the button labelled `label` until `done` holds: AX press, then focus + Space, focus + Return, a mouse
    /// click. Returns whether the screen changed.
    fn click(&self, label: &str, done: &dyn Fn() -> bool) -> bool {
        self.tree.raise();
        if let Some(b) = self.find(BUTTON, label) {
            if self.tree.press(&b) && self.wait(self.timing.press_done, || done().then_some(())).is_some() {
                return true;
            }
        }
        // The node is read again: the screen may have moved while the first try ran.
        let Some(b) = self.find(BUTTON, label) else {
            return done();
        };
        type Step<'s> = Box<dyn Fn() + 's>;
        let steps: [Step<'_>; 3] = [
            Box::new(|| {
                self.tree.focus(&b);
                self.pause(self.timing.settle);
                self.tree.key(KEY_SPACE);
            }),
            Box::new(|| {
                self.tree.focus(&b);
                self.pause(self.timing.settle);
                self.tree.key(KEY_RETURN);
            }),
            Box::new(|| {
                self.tree.raise();
                self.pause(self.timing.settle);
                if let Some((x, y, w, h)) = b.frame {
                    self.tree.click_at(x + w / 2.0, y + h / 2.0);
                }
            }),
        ];
        for step in steps {
            step();
            if self.wait(self.timing.fallback_done, || done().then_some(())).is_some() {
                return true;
            }
        }
        false
    }

    /// Sets the text of a field, reads it back, leaves the focus in the field.
    fn fill(&self, role: &str, label: &str, text: &str) -> Result<(), UiError> {
        for _ in 0..3 {
            let Some(field) = self.find(role, label) else {
                self.pause(self.timing.settle);
                continue;
            };
            self.tree.set_value(&field, text);
            self.pause(self.timing.settle);
            self.tree.raise();
            self.tree.focus(&field);
            self.pause(self.timing.settle);
            if self.tree.value(&field).as_deref() == Some(text) {
                return Ok(());
            }
        }
        Err(UiError::Failed("the field did not take the text".into()))
    }

    /// From the launched app to the "mail sent" screen.
    pub fn submit_email(&self, email: &str) -> Result<(), UiError> {
        let first = self.wait(self.timing.screen, || {
            if self.captcha() {
                return Some(false);
            }
            (self.find(BUTTON, "Commencer").is_some() || self.find(TEXT_FIELD, "E-mail").is_some()).then_some(true)
        });
        match first {
            Some(true) => {}
            Some(false) => return Err(UiError::NotFound("captcha".into())),
            None => return Err(UiError::NotFound("sign-in screen not seen".into())),
        }
        let gone = |label: &'static str| move || self.find(BUTTON, label).is_none();
        if self.find(BUTTON, "Accepter tous les cookies").is_some() {
            self.click("Accepter tous les cookies", &gone("Accepter tous les cookies"));
        }
        if self.find(BUTTON, "Commencer").is_some() {
            self.click("Commencer", &|| {
                self.find(TEXT_FIELD, "E-mail").is_some() || self.find(BUTTON, "Commencer").is_none()
            });
        }
        if self
            .wait(self.timing.field, || self.find(TEXT_FIELD, "E-mail").map(|_| ()))
            .is_none()
        {
            return Err(UiError::NotFound("e-mail field not seen".into()));
        }
        self.fill(TEXT_FIELD, "E-mail", email)?;
        self.tree.key(KEY_RETURN);
        if self.wait(self.timing.sent, || self.sent().then_some(())).is_some() {
            return Ok(());
        }
        // The Return did not send it: the button is the fallback.
        self.click("Continuer avec l", &|| self.sent());
        if self
            .wait(self.timing.sent_after_button, || self.sent().then_some(()))
            .is_some()
        {
            Ok(())
        } else {
            Err(UiError::NotFound("sent screen not seen".into()))
        }
    }

    /// Types the code in its field (which shows up a few seconds after the sentence) and submits it.
    pub fn submit_code(&self, code: &str) -> Result<(), UiError> {
        let Some(field) = self.wait(self.timing.code_field, || self.code_field()) else {
            return Err(UiError::NotFound("code field not seen".into()));
        };
        self.fill(TEXT_FIELD, field.label(), code)?;
        self.tree.key(KEY_RETURN);
        if self.find(BUTTON, "rifier l").is_some() {
            self.click("rifier l", &|| self.find(BUTTON, "rifier l").is_none());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// How a button reacts to the ways of pressing it.
    #[derive(Clone, Copy, PartialEq)]
    enum Reacts {
        AxPress,
        Space,
        Return,
        Mouse,
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Screen {
        Cookies,
        Start,
        Email,
        Sent,
        SentWithCode,
        Captcha,
        Empty,
    }

    struct Fake {
        screen: RefCell<Screen>,
        cookies_react: Reacts,
        start_react: Reacts,
        /// Return in the e-mail field sends the mail (else only the button does).
        return_sends: bool,
        /// The field refuses `set_value` this many times.
        stubborn: RefCell<u32>,
        field_text: RefCell<String>,
        focused: RefCell<Option<String>>,
        /// Pressed counts, to see what was tried.
        tries: RefCell<Vec<String>>,
        typed: RefCell<Vec<String>>,
        /// Calls of `nodes` after which the code field appears.
        code_after: RefCell<i32>,
    }

    impl Fake {
        fn new(screen: Screen) -> Self {
            Fake {
                screen: RefCell::new(screen),
                cookies_react: Reacts::AxPress,
                start_react: Reacts::AxPress,
                return_sends: true,
                stubborn: RefCell::new(0),
                field_text: RefCell::new(String::new()),
                focused: RefCell::new(None),
                tries: RefCell::new(vec![]),
                typed: RefCell::new(vec![]),
                code_after: RefCell::new(0),
            }
        }

        fn node(h: usize, title: &str, value: &str) -> Node {
            Node {
                handle: h,
                title: title.into(),
                desc: String::new(),
                value: value.into(),
                frame: Some((100.0, 200.0, 80.0, 20.0)),
            }
        }

        fn react(&self, how: Reacts, which: &str) {
            self.tries.borrow_mut().push(format!("{which}:{}", how as u8));
            let next = match (*self.screen.borrow(), which) {
                (Screen::Cookies, "cookies") => Some(Screen::Start),
                (Screen::Start, "start") => Some(Screen::Email),
                (Screen::Email, "continue") => Some(Screen::Sent),
                _ => None,
            };
            let reacts = match which {
                "cookies" => self.cookies_react,
                "start" => self.start_react,
                _ => Reacts::AxPress,
            };
            if reacts == how {
                if let Some(n) = next {
                    *self.screen.borrow_mut() = n;
                }
            }
        }

        fn which(node: &Node) -> &'static str {
            match node.handle {
                1 => "cookies",
                2 => "start",
                3 => "continue",
                _ => "other",
            }
        }
    }

    impl AxTree for Fake {
        fn nodes(&self, role: &str) -> Vec<Node> {
            let s = *self.screen.borrow();
            if s == Screen::Sent {
                let mut c = self.code_after.borrow_mut();
                *c -= 1;
                if *c < 0 {
                    drop(c);
                    *self.screen.borrow_mut() = Screen::SentWithCode;
                }
            }
            let s = *self.screen.borrow();
            let mut v = vec![];
            match (s, role) {
                (Screen::Cookies, BUTTON) => {
                    v.push(Self::node(1, "Accepter tous les cookies", ""));
                    v.push(Self::node(2, "Commencer", ""));
                }
                (Screen::Start, BUTTON) => v.push(Self::node(2, "Commencer", "")),
                (Screen::Email, BUTTON) => v.push(Self::node(3, "Continuer avec l'e-mail", "")),
                (Screen::Email, TEXT_FIELD) => v.push(Self::node(10, "E-mail", &self.field_text.borrow())),
                (Screen::Sent | Screen::SentWithCode, STATIC_TEXT) => {
                    v.push(Self::node(20, "", "Nous vous avons envoy\u{e9} un lien envoy\u{e9}"))
                }
                (Screen::SentWithCode, TEXT_FIELD) => v.push(Self::node(
                    11,
                    "Saisissez le code de v\u{e9}rification",
                    &self.field_text.borrow(),
                )),
                (Screen::Captcha, STATIC_TEXT) => v.push(Self::node(21, "", "Je ne suis pas un robot")),
                _ => {}
            }
            v
        }

        fn set_value(&self, _: &Node, value: &str) -> bool {
            let mut s = self.stubborn.borrow_mut();
            if *s > 0 {
                *s -= 1;
                return false;
            }
            *self.field_text.borrow_mut() = value.to_owned();
            true
        }

        fn value(&self, _: &Node) -> Option<String> {
            Some(self.field_text.borrow().clone())
        }

        fn press(&self, n: &Node) -> bool {
            let w = Self::which(n);
            self.react(Reacts::AxPress, w);
            match w {
                "cookies" => self.cookies_react == Reacts::AxPress,
                "start" => self.start_react == Reacts::AxPress,
                _ => true,
            }
        }

        fn focus(&self, n: &Node) -> bool {
            *self.focused.borrow_mut() = Some(Self::which(n).to_owned());
            true
        }

        fn key(&self, code: u16) {
            let f = self.focused.borrow().clone();
            match (code, f.as_deref()) {
                (KEY_SPACE, Some(w)) if w != "other" => self.react(Reacts::Space, w),
                (KEY_RETURN, Some(w)) if w != "other" => self.react(Reacts::Return, w),
                (KEY_RETURN, _) => {
                    self.typed.borrow_mut().push("return-in-field".into());
                    if self.return_sends && *self.screen.borrow() == Screen::Email {
                        *self.screen.borrow_mut() = Screen::Sent;
                    }
                }
                _ => {}
            }
        }

        fn click_at(&self, x: f64, y: f64) {
            assert_eq!((x, y), (140.0, 210.0), "the click lands on the centre of the button");
            let which = match *self.screen.borrow() {
                Screen::Cookies => "cookies",
                Screen::Start => "start",
                _ => return,
            };
            self.react(Reacts::Mouse, which);
        }

        fn raise(&self) {}
    }

    fn fast() -> Timing {
        Timing {
            screen: Duration::from_millis(400),
            field: Duration::from_millis(400),
            sent: Duration::from_millis(300),
            sent_after_button: Duration::from_millis(300),
            code_field: Duration::from_millis(600),
            press_done: Duration::from_millis(60),
            fallback_done: Duration::from_millis(60),
            poll: Duration::from_millis(5),
            settle: Duration::from_millis(1),
        }
    }

    #[test]
    fn the_main_process_is_told_from_its_helpers() {
        let ps = "  101 /usr/sbin/cfprefsd\n  202 /Applications/Claude.app/Contents/Frameworks/Claude Helper (Renderer).app/Contents/MacOS/Claude Helper (Renderer)\n  303 /Applications/Claude.app/Contents/MacOS/Claude\n";
        assert_eq!(parse_main_pid(ps), Some(303));
        assert_eq!(parse_main_pid("  1 /sbin/launchd\n"), None);
        assert_eq!(parse_main_pid(""), None);
    }

    #[test]
    fn the_address_goes_through_cookies_start_field_and_return() {
        let f = Fake::new(Screen::Cookies);
        Recipe::new(&f, fast()).submit_email("someone@example.test").unwrap();
        assert!(matches!(*f.screen.borrow(), Screen::Sent | Screen::SentWithCode));
        assert_eq!(*f.field_text.borrow(), "someone@example.test");
    }

    #[test]
    fn buttons_without_ax_press_fall_back_to_space_then_return_then_the_mouse() {
        let mut f = Fake::new(Screen::Cookies);
        f.cookies_react = Reacts::Space;
        f.start_react = Reacts::Return;
        Recipe::new(&f, fast()).submit_email("a@example.test").unwrap();
        assert!(matches!(*f.screen.borrow(), Screen::Sent | Screen::SentWithCode));
        let tries = f.tries.borrow().clone();
        assert!(
            tries.iter().any(|t| t == &format!("cookies:{}", Reacts::Space as u8)),
            "{tries:?}"
        );
        assert!(
            tries.iter().any(|t| t == &format!("start:{}", Reacts::Return as u8)),
            "{tries:?}"
        );

        let mut f = Fake::new(Screen::Start);
        f.start_react = Reacts::Mouse;
        Recipe::new(&f, fast()).submit_email("a@example.test").unwrap();
        assert!(matches!(*f.screen.borrow(), Screen::Sent | Screen::SentWithCode));
    }

    #[test]
    fn a_return_that_does_not_send_falls_back_to_the_button() {
        let mut f = Fake::new(Screen::Email);
        f.return_sends = false;
        Recipe::new(&f, fast()).submit_email("a@example.test").unwrap();
        assert!(matches!(*f.screen.borrow(), Screen::Sent | Screen::SentWithCode));
        assert!(f.tries.borrow().iter().any(|t| t.starts_with("continue:")));
    }

    #[test]
    fn a_field_that_refuses_the_text_is_retried_then_reported() {
        let f = Fake::new(Screen::Email);
        *f.stubborn.borrow_mut() = 2;
        Recipe::new(&f, fast()).submit_email("a@example.test").unwrap();
        let f = Fake::new(Screen::Email);
        *f.stubborn.borrow_mut() = 9;
        let e = Recipe::new(&f, fast()).submit_email("a@example.test").unwrap_err();
        assert!(matches!(e, UiError::Failed(_)), "{e:?}");
    }

    #[test]
    fn a_missing_screen_is_not_found_and_a_captcha_is_named() {
        let f = Fake::new(Screen::Empty);
        let e = Recipe::new(&f, fast()).submit_email("a@example.test").unwrap_err();
        assert_eq!(e, UiError::NotFound("sign-in screen not seen".into()));
        let f = Fake::new(Screen::Captcha);
        let e = Recipe::new(&f, fast()).submit_email("a@example.test").unwrap_err();
        assert_eq!(e, UiError::NotFound("captcha".into()));
    }

    #[test]
    fn the_code_field_is_waited_for_then_filled_and_submitted() {
        let f = Fake::new(Screen::Sent);
        *f.code_after.borrow_mut() = 4;
        Recipe::new(&f, fast()).submit_code("123456").unwrap();
        assert_eq!(*f.field_text.borrow(), "123456");
        assert_eq!(f.typed.borrow().as_slice(), &["return-in-field".to_owned()]);
    }

    #[test]
    fn a_code_field_that_never_comes_is_not_found() {
        let f = Fake::new(Screen::Sent);
        *f.code_after.borrow_mut() = i32::MAX;
        let e = Recipe::new(&f, fast()).submit_code("123456").unwrap_err();
        assert_eq!(e, UiError::NotFound("code field not seen".into()));
    }
}
