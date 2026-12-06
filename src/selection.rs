//! Read explicit UI Automation selections from the HWND that owned Ctrl+Tab.
#[path = "selection/chromium.rs"]
mod chromium;
use std::{
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HWND, POINT},
        System::{Com::*, Threading::GetCurrentThreadId},
        UI::{
            Accessibility::*,
            WindowsAndMessaging::{
                GA_ROOT, GUITHREADINFO, GetAncestor, GetForegroundWindow, GetGUIThreadInfo,
                GetPhysicalCursorPos, GetWindowThreadProcessId, WindowFromPhysicalPoint,
            },
        },
    },
    core::Interface,
};

const CAPTURE_TIMEOUT: Duration = Duration::from_millis(850);
const BROWSER_TIMEOUT: Duration = Duration::from_millis(1500);
const UIA_RETRY_DELAYS_MS: &[u64] = &[0, 45, 95, 160];
const PROVIDER_TIMEOUT_MS: u32 = 220;
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const MAX_SELECTION_UNITS: usize = 1_048_576;
const MAX_SELECTION_RANGES: i32 = 16;

#[derive(Clone, Copy, Debug)]
pub struct Source {
    window: usize,
    process: u32,
    focus_window: usize,
    pointer: Option<POINT>,
    created_at: Instant,
}

impl Source {
    fn foreground() -> Option<Self> {
        Self::from_window(unsafe { GetForegroundWindow() })
    }

    fn from_window(window: HWND) -> Option<Self> {
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        if thread == 0 || process == 0 {
            return None;
        }
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let focus_window = unsafe { GetGUIThreadInfo(thread, &mut info) }
            .ok()
            .filter(|_| unsafe { GetAncestor(info.hwndFocus, GA_ROOT) } == window)
            .map_or(0, |_| info.hwndFocus.0 as usize);
        let mut point = POINT::default();
        let pointer = unsafe {
            GetPhysicalCursorPos(&mut point).is_ok()
                && GetAncestor(WindowFromPhysicalPoint(point), GA_ROOT) == window
        }
        .then_some(point);
        Some(Self {
            window: window.0 as usize,
            process,
            focus_window,
            pointer,
            created_at: Instant::now(),
        })
    }

    pub fn allows_capture(&self) -> bool {
        let window = HWND(self.window as _);
        let mut process = 0;
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut process)) != 0
                && process == self.process
                && (GetForegroundWindow() == window || crate::native::popup_owns_foreground())
        }
    }
}

#[derive(Clone)]
pub struct CaptureRequest {
    pub source: Source,
    deadline: Instant,
    state: Arc<CaptureState>,
    receive: Arc<Mutex<Option<mpsc::Receiver<Option<String>>>>>,
}
impl CaptureRequest {
    /// Queue the UIA call in WM_HOTKEY, before desktop discovery or WinUI setup.
    pub fn new() -> Option<Self> {
        let source = Source::foreground()?;
        let deadline = source.created_at + BROWSER_TIMEOUT;
        let state = Arc::new(CaptureState::default());
        let (reply, receive) = mpsc::sync_channel(1);
        CaptureWorkers::shared().submit(Job {
            request: source,
            deadline,
            state: state.clone(),
            reply,
        });
        Some(Self {
            source,
            deadline,
            state,
            receive: Arc::new(Mutex::new(Some(receive))),
        })
    }

    pub fn capture(&self, cancelled: &dyn Fn() -> bool) -> Option<String> {
        let receive = self.receive.lock().unwrap().take()?;
        loop {
            if cancelled() || !self.source.allows_capture() {
                self.state.cancel();
                return None;
            }
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            match receive.recv_timeout(POLL_INTERVAL.min(remaining)) {
                Ok(result) => {
                    return result.filter(|_| !cancelled() && self.source.allows_capture());
                }
                Err(mpsc::RecvTimeoutError::Timeout) if remaining.is_zero() => {
                    self.state.cancel();
                    return None;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
        }
    }
}

#[derive(Default)]
struct CaptureState {
    stopped: AtomicBool,
    thread: Mutex<Option<u32>>,
}
impl CaptureState {
    fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        // Keep the ID leased until cancellation is issued. The worker cannot
        // accidentally receive a cancellation for a later job on the same MTA.
        let thread = self.thread.lock().unwrap();
        if let Some(id) = *thread {
            let _ = unsafe { CoCancelCall(id, 0) };
        }
    }
}
struct Job {
    request: Source,
    deadline: Instant,
    state: Arc<CaptureState>,
    reply: mpsc::SyncSender<Option<String>>,
}
impl Job {
    fn active(&self) -> bool {
        !self.state.stopped.load(Ordering::Acquire)
            && Instant::now() < self.deadline
            && self.request.allows_capture()
    }
}

// Keep UIA connected between shortcuts (browsers may initialize accessibility
// lazily). A second MTA can serve the next shortcut while an old provider is
// still unwinding. There is only one pending job: the most recent selection.
#[derive(Default)]
struct CaptureWorkers {
    pending: Mutex<Option<Job>>,
    available: Condvar,
}
impl CaptureWorkers {
    fn shared() -> &'static Self {
        static WORKERS: OnceLock<Arc<CaptureWorkers>> = OnceLock::new();
        WORKERS.get_or_init(|| {
            let pool = Arc::new(Self::default());
            for _ in 0..2 {
                let worker = pool.clone();
                let _ = std::thread::Builder::new()
                    .name("selected-text-uia".into())
                    .spawn(move || worker.run());
            }
            pool
        })
    }
    fn submit(&self, job: Job) {
        let mut pending = self.pending.lock().unwrap();
        if pending
            .as_ref()
            .is_some_and(|newer| newer.request.created_at > job.request.created_at)
        {
            return;
        }
        *pending = Some(job);
        drop(pending);
        self.available.notify_one();
    }
    fn run(&self) {
        let Some(_apartment) = Apartment::new() else {
            return;
        };
        let _cancellation = unsafe { CoEnableCallCancellation(None) };
        let mut automation = create_automation();
        loop {
            let job = {
                let slot = self.pending.lock().unwrap();
                self.available
                    .wait_while(slot, |s| s.is_none())
                    .unwrap()
                    .take()
                    .unwrap()
            };
            if !job.active() {
                continue;
            }
            *job.state.thread.lock().unwrap() = Some(unsafe { GetCurrentThreadId() });
            if automation.is_none() {
                automation = create_automation();
            }
            let selected = automation.as_ref().and_then(|a| read_selection(a, &job));
            *job.state.thread.lock().unwrap() = None;
            let _ = job.reply.send(selected.filter(|_| job.active()));
        }
    }
}

pub fn warm_up() {
    CaptureWorkers::shared();
}

fn read_selection(automation: &IUIAutomation, job: &Job) -> Option<String> {
    let source = job.request;
    let renderers = chromium::renderer_windows(source);
    if !renderers.is_empty() {
        return chromium::read_with_retry(automation, source, &renderers, &|| job.active());
    }
    let active = || job.active() && Instant::now() < source.created_at + CAPTURE_TIMEOUT;
    retry_selection(UIA_RETRY_DELAYS_MS, &active, |_| {
        read_uia(automation, source, &active)
    })
}

fn retry_selection(
    delays_ms: &[u64],
    active: &dyn Fn() -> bool,
    mut read: impl FnMut(usize) -> Selected,
) -> Option<String> {
    for (attempt, &delay) in delays_ms.iter().enumerate() {
        let wake = Instant::now() + Duration::from_millis(delay);
        loop {
            if !active() {
                return None;
            }
            let remaining = wake.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            std::thread::sleep(remaining.min(POLL_INTERVAL));
        }
        match read(attempt) {
            Selected::Text(text) => return Some(text),
            Selected::Protected => return None,
            Selected::Empty => (),
        }
    }
    None
}

fn read_uia(automation: &IUIAutomation, origin: Source, active: &dyn Fn() -> bool) -> Selected {
    if !active() {
        return Selected::Empty;
    }
    let source = HWND(origin.window as _);
    // A source's focused child is captured at hotkey time. UIA's global focused
    // element may already belong to the translator, particularly on WinUI/CEF.
    let focused = if unsafe { GetForegroundWindow() } == source {
        unsafe { automation.GetFocusedElement() }
            .ok()
            .filter(|e| anchored_to(automation, e, source, active))
    } else {
        None
    }
    .or_else(|| {
        let child = HWND(origin.focus_window as _);
        (!child.is_invalid() && active() && unsafe { GetAncestor(child, GA_ROOT) } == source)
            .then(|| unsafe { automation.ElementFromHandle(child) }.ok())
            .flatten()
    });
    if let Some(element) = &focused {
        match inspect_element(element, source, active) {
            Selected::Empty => (),
            result => return result,
        }
    }
    // The pointer often rests on the selected word while keyboard focus stays
    // on a document host. Look there before enumerating an entire browser tree.
    if let Some(point) = origin.pointer
        && active()
        && unsafe { GetAncestor(WindowFromPhysicalPoint(point), GA_ROOT) } == source
        && let Ok(pointed) = unsafe { automation.ElementFromPoint(point) }
        && anchored_to(automation, &pointed, source, active)
    {
        match read_ancestors(automation, pointed, source, active) {
            Selected::Empty => (),
            result => return result,
        }
    }
    if let Some(focused) = focused
        && active()
        && safe_window(&focused, source, active).is_some_and(|w| w != source)
        && let Ok(walker) = unsafe { automation.ControlViewWalker() }
        && let Ok(parent) = unsafe { walker.GetParentElement(&focused) }
    {
        match read_ancestors(automation, parent, source, active) {
            Selected::Empty => (),
            result => return result,
        }
    }
    read_scoped_selection(automation, source, active)
}

// Global UIA lookups can return a windowless descendant, including from a
// different application if focus or the window under the pointer just changed.
fn anchored_to(
    automation: &IUIAutomation,
    element: &IUIAutomationElement,
    source: HWND,
    active: &dyn Fn() -> bool,
) -> bool {
    let mut node = element.clone();
    let mut walker = None;
    for _ in 0..64 {
        if !active() {
            break;
        }
        let Ok(window) = (unsafe { node.CurrentNativeWindowHandle() }) else {
            break;
        };
        if !window.is_invalid() {
            return belongs_to(window, source);
        }
        if walker.is_none() {
            walker = unsafe { automation.RawViewWalker() }.ok();
        }
        let Some(parent) = walker
            .as_ref()
            .and_then(|w| unsafe { w.GetParentElement(&node) }.ok())
        else {
            break;
        };
        node = parent;
    }
    false
}

fn read_ancestors(
    automation: &IUIAutomation,
    mut element: IUIAutomationElement,
    source: HWND,
    active: &dyn Fn() -> bool,
) -> Selected {
    let mut walker = None;
    for _ in 0..10 {
        let Some(window) = safe_window(&element, source, active) else {
            break;
        };
        match read_safe_element(&element, active) {
            Selected::Empty => (),
            selection => return selection,
        }
        if window == source || !active() {
            break;
        }
        if walker.is_none() {
            walker = unsafe { automation.ControlViewWalker() }.ok();
        }
        let Some(parent) = walker
            .as_ref()
            .and_then(|w| unsafe { w.GetParentElement(&element) }.ok())
        else {
            break;
        };
        element = parent;
    }
    Selected::Empty
}

fn read_scoped_selection(
    automation: &IUIAutomation,
    source: HWND,
    active: &dyn Fn() -> bool,
) -> Selected {
    if !active() {
        return Selected::Empty;
    }
    let Ok(root) = (unsafe { automation.ElementFromHandle(source) }) else {
        return Selected::Empty;
    };
    match inspect_element(&root, source, active) {
        Selected::Empty => read_descendant_selection(automation, &root, source, active)
            .map_or(Selected::Empty, Selected::Text),
        result => result,
    }
}

fn read_descendant_selection(
    automation: &IUIAutomation,
    root: &IUIAutomationElement,
    source: HWND,
    active: &dyn Fn() -> bool,
) -> Option<String> {
    if !active() {
        return None;
    }
    let condition = unsafe {
        automation.CreatePropertyCondition(UIA_IsTextPatternAvailablePropertyId, &true.into())
    }
    .ok()?;
    let cache = unsafe { automation.CreateCacheRequest() }.ok()?;
    unsafe {
        cache.AddProperty(UIA_IsPasswordPropertyId).ok()?;
        cache.AddProperty(UIA_NativeWindowHandlePropertyId).ok()?;
        cache.AddPattern(UIA_TextPatternId).ok()?;
    }
    let elements =
        unsafe { root.FindAllBuildCache(TreeScope_Descendants, &condition, &cache) }.ok()?;
    let count = unsafe { elements.Length() }.ok()?;
    for i in 0..count {
        if !active() {
            break;
        }
        if let Ok(element) = unsafe { elements.GetElement(i) }
            && unsafe { element.CachedIsPassword() }.is_ok_and(|v| !v.as_bool())
            && unsafe { element.CachedNativeWindowHandle() }.is_ok_and(|w| belongs_to(w, source))
            && let Ok(pattern) =
                unsafe { element.GetCachedPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }
            && let Ok(ranges) = unsafe { pattern.GetSelection() }
            && let Some(text) = selected_ranges(&ranges, active)
        {
            return Some(text);
        }
    }
    None
}

#[derive(Debug, PartialEq)]
enum Selected {
    Empty,
    Protected,
    Text(String),
}
fn safe_window(
    element: &IUIAutomationElement,
    source: HWND,
    active: &dyn Fn() -> bool,
) -> Option<HWND> {
    if !active() {
        return None;
    }
    let window = unsafe { element.CurrentNativeWindowHandle() }.ok()?;
    belongs_to(window, source).then_some(window)
}
fn belongs_to(window: HWND, source: HWND) -> bool {
    window.is_invalid() || window == source || unsafe { GetAncestor(window, GA_ROOT) } == source
}
fn inspect_element(
    element: &IUIAutomationElement,
    source: HWND,
    active: &dyn Fn() -> bool,
) -> Selected {
    if safe_window(element, source, active).is_some() {
        read_safe_element(element, active)
    } else {
        Selected::Empty
    }
}
fn read_safe_element(element: &IUIAutomationElement, active: &dyn Fn() -> bool) -> Selected {
    if !active() || !unsafe { element.CurrentIsPassword() }.is_ok_and(|v| !v.as_bool()) {
        return Selected::Protected;
    }
    let pattern: windows::core::Result<IUIAutomationTextPattern> =
        unsafe { element.GetCurrentPatternAs(UIA_TextPatternId) };
    let Some(ranges) = pattern.ok().and_then(|p| unsafe { p.GetSelection() }.ok()) else {
        return Selected::Empty;
    };
    selected_ranges(&ranges, active).map_or(Selected::Empty, Selected::Text)
}
fn selected_ranges(
    ranges: &IUIAutomationTextRangeArray,
    active: &dyn Fn() -> bool,
) -> Option<String> {
    let count = unsafe { ranges.Length() }.ok()?;
    if !(1..=MAX_SELECTION_RANGES).contains(&count) {
        return None;
    }
    let mut text = String::new();
    let mut remaining = MAX_SELECTION_UNITS;
    for i in 0..count {
        if !active() {
            return None;
        }
        let range = unsafe { ranges.GetElement(i) }.ok()?;
        // A collapsed caret returns an empty BSTR. No need for a separate
        // cross-process CompareEndpoints call on every provider and range.
        let part = unsafe { range.GetText((remaining + 1) as i32) }.ok()?;
        if part.is_empty() {
            continue;
        }
        if !text.is_empty() {
            remaining = remaining.checked_sub(1)?;
            text.push('\n');
        }
        remaining = remaining.checked_sub(part.len())?;
        text.push_str(&String::from_utf16_lossy(&part));
    }
    (!text.trim().is_empty()).then_some(text)
}
fn create_automation() -> Option<IUIAutomation> {
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }
            .or_else(|_| unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) })
            .ok()?;
    if let Ok(options) = automation.cast::<IUIAutomation2>() {
        unsafe {
            let _ = options.SetAutoSetFocus(false);
            let _ = options.SetConnectionTimeout(PROVIDER_TIMEOUT_MS);
            let _ = options.SetTransactionTimeout(PROVIDER_TIMEOUT_MS);
        }
    }
    Some(automation)
}
struct Apartment;
impl Apartment {
    fn new() -> Option<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .is_ok()
            .then_some(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type Raw = *mut std::ffi::c_void;
    fn expired_source() -> Source {
        Source {
            window: 0,
            process: 0,
            focus_window: 0,
            pointer: None,
            created_at: Instant::now() - CAPTURE_TIMEOUT,
        }
    }
    #[test]
    fn uia_retries_until_the_provider_publishes_a_selection() {
        let mut attempts = Vec::new();
        let text = retry_selection(UIA_RETRY_DELAYS_MS, &|| true, |attempt| {
            attempts.push(attempt);
            if attempt == 3 {
                Selected::Text("delayed".into())
            } else {
                Selected::Empty
            }
        });
        assert_eq!(text.as_deref(), Some("delayed"));
        assert_eq!(attempts, [0, 1, 2, 3]);
    }

    #[test]
    fn uia_stops_on_the_first_protected_result_or_warm_selection() {
        for text in [None, Some("warm")] {
            let mut reads = 0;
            let captured = retry_selection(UIA_RETRY_DELAYS_MS, &|| true, |attempt| {
                assert_eq!(attempt, 0);
                reads += 1;
                match text {
                    Some(text) => Selected::Text(text.into()),
                    None => Selected::Protected,
                }
            });
            assert_eq!(reads, 1);
            assert_eq!(captured.as_deref(), text);
        }
    }

    #[test]
    fn retries_stop_when_the_source_is_no_longer_active() {
        let active = std::cell::Cell::new(true);
        let captured = retry_selection(UIA_RETRY_DELAYS_MS, &|| active.get(), |attempt| {
            assert_eq!(attempt, 0);
            active.set(false);
            Selected::Empty
        });
        assert!(!active.get());
        assert!(captured.is_none());
    }

    #[test]
    fn expired_or_cancelled_request_does_not_query_the_desktop() {
        let (reply, _) = mpsc::sync_channel(1);
        let job = Job {
            request: expired_source(),
            deadline: Instant::now(),
            state: Default::default(),
            reply,
        };
        assert!(!job.active());
        job.state.cancel();
        assert!(!job.active());
    }
    #[test]
    fn busy_workers_keep_only_the_newest_waiting_shortcut() {
        let pool = CaptureWorkers::default();
        let submit = || {
            let (reply, receive) = mpsc::sync_channel(1);
            pool.submit(Job {
                request: expired_source(),
                deadline: Instant::now(),
                state: Default::default(),
                reply,
            });
            receive
        };
        let old = submit();
        let new = submit();
        assert_eq!(old.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        pool.pending
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .reply
            .send(Some("current".into()))
            .unwrap();
        assert_eq!(new.recv().unwrap().as_deref(), Some("current"));
    }
    // Use the operating system's real EDIT accessibility provider, in a second
    // process. The fixture stays off screen with WS_EX_NOACTIVATE and never
    // changes focus, the clipboard, or keyboard/mouse state. This catches COM
    // ABI and provider behavior which a mocked TextPattern cannot verify.
    #[test]
    fn source_search_finds_unfocused_selection_and_skips_empty_and_password_controls() {
        let foreground = unsafe { GetForegroundWindow() };
        let fixture = HiddenFixture::start();
        let _apartment = Apartment::new().expect("MTA");
        let automation = create_automation().expect("UI Automation");
        let source = HWND(fixture.window as Raw);
        assert_ne!(source, unsafe { GetForegroundWindow() });
        let mut origin = Source::from_window(source).unwrap();
        origin.pointer = None;
        assert!(!origin.allows_capture());

        // The first Edit has only a caret; the second has a selection. An empty
        // candidate must not end the search before the selected sibling.
        assert_eq!(
            read_uia(&automation, origin, &|| true),
            Selected::Text("Synthetic".into()),
        );
        fixture.select(0);
        assert_eq!(
            read_scoped_selection(&automation, source, &|| true),
            Selected::Empty
        );

        // Keep the password selection while changing the ordinary Edit. Only
        // the ordinary explicit selection is read.
        fixture.select(1);
        assert_eq!(
            read_scoped_selection(&automation, source, &|| true),
            Selected::Text("Synthetic".into()),
        );
        fixture.select(2);
        assert_eq!(
            read_scoped_selection(&automation, source, &|| true),
            Selected::Text("中文🪟".into()),
        );
        // The same helper process also owns a second window with a selection.
        // It must not be returned when the requested source has only a caret.
        fixture.select(0);
        origin.focus_window = fixture.other_edit;
        let foreign =
            unsafe { automation.ElementFromHandle(HWND(origin.focus_window as Raw)) }.unwrap();
        assert!(!anchored_to(&automation, &foreign, source, &|| true));
        assert_eq!(read_uia(&automation, origin, &|| true), Selected::Empty);
        // A large document can expose dozens of text providers before the
        // selected one. Address a known ordinary Edit beyond the old limit.
        let root = unsafe { automation.ElementFromHandle(source) }.unwrap();
        let condition = unsafe {
            automation.CreatePropertyCondition(UIA_IsTextPatternAvailablePropertyId, &true.into())
        }
        .unwrap();
        let elements = unsafe { root.FindAll(TreeScope_Descendants, &condition) }.unwrap();
        let late = (32..unsafe { elements.Length().unwrap() })
            .filter_map(|i| unsafe { elements.GetElement(i) }.ok())
            .find(|e| unsafe { e.CurrentIsPassword() }.is_ok_and(|p| !p.as_bool()))
            .unwrap();
        let late_window = unsafe { late.CurrentNativeWindowHandle() }.unwrap();
        assert!(!late_window.is_invalid());
        unsafe { SendMessageW(late_window.0, 0x00b1, 10, 14) };
        assert_eq!(
            read_scoped_selection(&automation, source, &|| true),
            Selected::Text("中文🪟".into())
        );
        assert_eq!(unsafe { GetForegroundWindow() }, foreground);
    }

    #[test]
    fn source_search_reads_same_process_selection_without_reading_passwords() {
        let foreground = unsafe { GetForegroundWindow() };
        let fixture = LocalFixture::start();
        let _apartment = Apartment::new().expect("MTA");
        let automation = create_automation().expect("UI Automation");
        let source = HWND(fixture.window as Raw);
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(source, Some(&mut process)) };
        assert_eq!(process, std::process::id());
        let child = |index| unsafe {
            automation
                .ElementFromHandle(HWND(GetDlgItem(source.0, index)))
                .unwrap()
        };
        let password = unsafe { child(1).CurrentNativeWindowHandle() }.unwrap();
        assert_eq!(
            read_scoped_selection(&automation, password, &|| true),
            Selected::Protected
        );
        let desktop = unsafe { windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow() };
        assert!(safe_window(&child(3), desktop, &|| true).is_none());
        assert!(matches!(
            read_ancestors(&automation, child(1), source, &|| true),
            Selected::Protected
        ));
        assert!(matches!(
            read_ancestors(&automation, child(3), source, &|| true),
            Selected::Text(word) if word == "Synthetic"
        ));
        assert_eq!(
            read_scoped_selection(&automation, source, &|| true),
            Selected::Text("Synthetic".into()),
        );
        unsafe { SendMessageW(source.0, 0x8001, 0, 0) };
        assert_eq!(
            read_scoped_selection(&automation, source, &|| true),
            Selected::Empty
        );
        unsafe { SendMessageW(source.0, 0x8001, 2, 0) };
        assert_eq!(
            read_scoped_selection(&automation, source, &|| true),
            Selected::Text("中文🪟".into()),
        );
        assert_eq!(
            read_scoped_selection(&automation, source, &|| false),
            Selected::Empty
        );
        assert_eq!(unsafe { GetForegroundWindow() }, foreground);
    }

    #[test]
    #[ignore = "helper process for source_search_finds_unfocused_selection"]
    fn hidden_text_provider_fixture() {
        let Some(path) = std::env::var_os("WINTRANSLATER_SELECTION_FIXTURE") else {
            return;
        };
        run_hidden_fixture(|window, other_edit| {
            std::fs::write(path, format!("{window} {other_edit}")).expect("fixture ready");
        });
    }

    fn run_hidden_fixture(ready: impl FnOnce(usize, usize)) {
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let name: Vec<u16> = "WinTranslaterSelectionTest\0".encode_utf16().collect();
        let class = FixtureWindowClass {
            style: 0,
            procedure: fixture_window_proc,
            class_extra: 0,
            window_extra: 0,
            instance,
            icon: std::ptr::null_mut(),
            cursor: std::ptr::null_mut(),
            background: std::ptr::null_mut(),
            menu: std::ptr::null(),
            name: name.as_ptr(),
        };
        assert_ne!(unsafe { RegisterClassW(&class) }, 0);
        let window = unsafe {
            CreateWindowExW(
                0x0800_0080,
                name.as_ptr(),
                name.as_ptr(),
                0x9000_0000,
                -32000,
                -32000,
                320,
                240,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            )
        };
        assert!(!window.is_null());
        let edit_class: Vec<u16> = "EDIT\0".encode_utf16().collect();
        let text: Vec<u16> = "Synthetic 中文🪟 selected text\0".encode_utf16().collect();
        // A password control and an empty Edit precede the selected Edit.
        for index in 1..=36 {
            let style = if index == 1 { 0x20 } else { 0 };
            let edit = unsafe {
                CreateWindowExW(
                    0,
                    edit_class.as_ptr(),
                    text.as_ptr(),
                    0x5000_0104 | style,
                    0,
                    (index - 1) * 60,
                    300,
                    50,
                    window,
                    index as usize as Raw,
                    instance,
                    std::ptr::null_mut(),
                )
            };
            assert!(!edit.is_null());
            unsafe { SendMessageW(edit, 0x00b1, 0, if matches!(index, 1 | 3) { 9 } else { 0 }) };
        }
        let other_window = unsafe {
            CreateWindowExW(
                0x0800_0080,
                name.as_ptr(),
                name.as_ptr(),
                0x9000_0000,
                -32000,
                -32000,
                320,
                240,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            )
        };
        assert!(!other_window.is_null());
        let other_edit = unsafe {
            CreateWindowExW(
                0,
                edit_class.as_ptr(),
                text.as_ptr(),
                0x5000_0104,
                0,
                0,
                300,
                50,
                other_window,
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            )
        };
        assert!(!other_edit.is_null());
        unsafe { SendMessageW(other_edit, 0x00b1, 0, 9) };
        ready(window as usize, other_edit as usize);
        let mut message: FixtureMessage = unsafe { std::mem::zeroed() };
        while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        unsafe { DestroyWindow(window) };
        unsafe { DestroyWindow(other_window) };
    }

    struct LocalFixture {
        window: usize,
        thread: Option<std::thread::JoinHandle<()>>,
    }
    impl LocalFixture {
        fn start() -> Self {
            let (sender, receiver) = mpsc::sync_channel(1);
            let thread = std::thread::spawn(move || {
                run_hidden_fixture(|window, _| sender.send(window).expect("fixture receiver"));
            });
            Self {
                window: receiver
                    .recv_timeout(Duration::from_secs(5))
                    .expect("same-process fixture ready"),
                thread: Some(thread),
            }
        }
    }
    impl Drop for LocalFixture {
        fn drop(&mut self) {
            unsafe { PostMessageW(self.window as Raw, 0x0010, 0, 0) };
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    struct HiddenFixture {
        child: std::process::Child,
        window: usize,
        other_edit: usize,
        ready_file: std::path::PathBuf,
    }
    impl HiddenFixture {
        fn start() -> Self {
            let ready_file = std::env::temp_dir().join(format!(
                "wintranslater-selection-test-{}.state",
                std::process::id(),
            ));
            let _ = std::fs::remove_file(&ready_file);
            let module = module_path!().split_once("::").unwrap().1;
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    &format!("{module}::hidden_text_provider_fixture"),
                    "--ignored",
                ])
                .env("WINTRANSLATER_SELECTION_FIXTURE", &ready_file)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("hidden source process");
            let mut fixture = Self {
                child,
                window: 0,
                other_edit: 0,
                ready_file,
            };
            let start = Instant::now();
            loop {
                if let Ok(value) = std::fs::read_to_string(&fixture.ready_file)
                    && let Some((window, other_edit)) = value.split_once(' ')
                    && let (Ok(window), Ok(other_edit)) = (window.parse(), other_edit.parse())
                {
                    fixture.window = window;
                    fixture.other_edit = other_edit;
                    return fixture;
                }
                assert!(
                    fixture.child.try_wait().unwrap().is_none(),
                    "fixture exited"
                );
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "fixture startup timeout"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        fn select(&self, selected: usize) {
            // Synchronous message to our own test process, never a foreign app.
            unsafe { SendMessageW(self.window as Raw, 0x8001, selected, 0) };
        }
    }
    impl Drop for HiddenFixture {
        fn drop(&mut self) {
            if self.window != 0 {
                unsafe { SendMessageW(self.window as Raw, 0x0010, 0, 0) };
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_file(&self.ready_file);
        }
    }
    unsafe extern "system" fn fixture_window_proc(
        window: Raw,
        message: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        match message {
            0x0010 => {
                unsafe { PostQuitMessage(0) };
                0
            }
            0x8001 => {
                let (start, end) = match wparam {
                    0 => (0, 0),
                    2 => (10, 14),
                    _ => (0, 9),
                };
                unsafe {
                    SendMessageW(GetDlgItem(window, 3), 0x00b1, start, end);
                }
                0
            }
            _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
    }
    #[repr(C)]
    struct FixtureWindowClass {
        style: u32,
        procedure: unsafe extern "system" fn(Raw, u32, usize, isize) -> isize,
        class_extra: i32,
        window_extra: i32,
        instance: Raw,
        icon: Raw,
        cursor: Raw,
        background: Raw,
        menu: *const u16,
        name: *const u16,
    }
    #[repr(C)]
    struct FixtureMessage {
        window: Raw,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        point: [i32; 2],
        private: u32,
    }
    // These test-only SDK-compatible structures intentionally mirror the
    // independent narrow Win32 declarations used by native.rs/desktop.rs.
    #[allow(clashing_extern_declarations)]
    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassW(class: *const FixtureWindowClass) -> u16;
        fn CreateWindowExW(
            extended: u32,
            class: *const u16,
            title: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Raw,
            menu: Raw,
            instance: Raw,
            data: Raw,
        ) -> Raw;
        fn DefWindowProcW(window: Raw, message: u32, wparam: usize, lparam: isize) -> isize;
        fn SendMessageW(window: Raw, message: u32, wparam: usize, lparam: isize) -> isize;
        fn PostMessageW(window: Raw, message: u32, wparam: usize, lparam: isize) -> i32;
        fn GetDlgItem(window: Raw, identifier: i32) -> Raw;
        fn GetMessageW(message: *mut FixtureMessage, window: Raw, min: u32, max: u32) -> i32;
        fn TranslateMessage(message: *const FixtureMessage) -> i32;
        fn DispatchMessageW(message: *const FixtureMessage) -> isize;
        fn PostQuitMessage(code: i32);
        fn DestroyWindow(window: Raw) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Raw;
    }
}
