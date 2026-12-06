use super::*;
use crate::selection::{Apartment, BROWSER_TIMEOUT, create_automation};
use std::{
    fs,
    process::{Child, Command},
    time::{Duration, Instant, SystemTime},
};
use windows::Win32::System::Threading::GetCurrentThreadId;

#[test]
fn renderer_order_keeps_focus_then_pointer_then_remaining_visible_windows() {
    let [a, b, c, d] = [1usize, 2, 3, 4].map(|handle| HWND(handle as _));
    for (focus, pointer, expected) in [
        (Some(c), Some(d), [c, d, a, b]),
        (Some(c), Some(c), [c, a, b, d]),
        (None, Some(b), [b, a, c, d]),
        (None, None, [a, b, c, d]),
    ] {
        let mut windows = [a, b, c, d];
        prioritize_renderers(&mut windows, focus, pointer);
        assert_eq!(windows, expected);
    }
}

#[test]
fn cold_second_renderer_publishes_selection_after_attempt_two() {
    let mut probes = Vec::new();
    let mut fallbacks = Vec::new();
    let result = retry_selection(&[0; RETRY_DELAYS_MS.len()], &|| true, |attempt| {
        read_attempt(
            attempt,
            &[17, 23],
            &|| true,
            |renderer| {
                probes.push((attempt, renderer));
                Some(if renderer == 23 && attempt == 4 {
                    Selected::Text("late selection".into())
                } else {
                    Selected::Empty
                })
            },
            || {
                fallbacks.push(attempt);
                Selected::Empty
            },
        )
    });
    assert_eq!(result.as_deref(), Some("late selection"));
    let expected: Vec<_> = (0..=4).flat_map(|i| [(i, 17), (i, 23)]).collect();
    assert_eq!(probes, expected);
    assert_eq!(fallbacks, [1, 3]);
}

#[test]
fn protected_renderer_or_uia_stops_all_further_probes() {
    for protected_in_renderer in [true, false] {
        let mut probes = Vec::new();
        let result = retry_selection(&[0; RETRY_DELAYS_MS.len()], &|| true, |attempt| {
            read_attempt(
                attempt,
                &[17, 23],
                &|| true,
                |renderer| {
                    probes.push((attempt, renderer));
                    Some(if protected_in_renderer {
                        Selected::Protected
                    } else {
                        Selected::Empty
                    })
                },
                || {
                    assert!(!protected_in_renderer);
                    assert_eq!(attempt, 1);
                    Selected::Protected
                },
            )
        });
        assert!(result.is_none());
        if protected_in_renderer {
            assert_eq!(probes, [(0, 17)]);
        } else {
            assert_eq!(probes, [(0, 17), (0, 23), (1, 17), (1, 23)]);
        }
    }
}

#[test]
fn stale_renderers_allow_immediate_uia_fallback() {
    let result = read_attempt(
        0,
        &[17, 23],
        &|| true,
        |_| None,
        || Selected::Text("UIA selection".into()),
    );
    assert!(matches!(result, Selected::Text(text) if text == "UIA selection"));
}

#[test]
fn renderer_leaving_scope_during_probe_discards_text_and_preserves_protected() {
    let disappears_during_read = |selection| {
        let visible = std::cell::Cell::new(true);
        probe_renderer(
            || visible.get(),
            || {
                visible.set(false);
                selection
            },
        )
    };
    assert!(disappears_during_read(Selected::Text("stale".into())).is_none());
    assert!(matches!(
        disappears_during_read(Selected::Protected),
        Some(Selected::Protected)
    ));
}

#[test]
fn embedded_placeholders_preserve_surrounding_utf16_and_selected_children() {
    let range: Vec<_> = "🌲\u{fffc}a\u{fffc}\u{fffc}\u{fffc}z"
        .encode_utf16()
        .collect();
    let mut output = Vec::new();
    let result = append_range(
        &range,
        &mut output,
        |offset| match offset {
            2 | 5 => Ok(None), // Unresolved object or an object without AccessibleText.
            4 => Ok(Some("link")),
            6 => Ok(Some("paragraph")),
            _ => panic!("unexpected UTF-16 offset {offset}"),
        },
        |text, adjacent, output| {
            if text == "paragraph" && adjacent {
                append(output, &[10])?;
            }
            append(output, &text.encode_utf16().collect::<Vec<_>>())
        },
    );
    assert!(result.is_ok());
    assert_eq!(String::from_utf16(&output).unwrap(), "🌲alink\nparagraphz");
}

#[test]
fn protected_embedded_object_rejects_the_whole_range() {
    let range: Vec<_> = "prefix\u{fffc}\u{fffc}suffix".encode_utf16().collect();
    let result = append_range(
        &range,
        &mut Vec::new(),
        |offset| {
            assert_eq!(offset, 6);
            Err(Selected::Protected)
        },
        |(): (), _, _| panic!("protected child was read"),
    );
    assert!(matches!(result, Err(Selected::Protected)));
}

// Run the test executable on a WinTranslaterProbe private desktop (the test
// installer helper creates one), with WINTRANSLATER_TEST_CEFCLIENT pointing to
// an official cefclient.exe. Never open the fixture on the user's desktop.
#[test]
#[ignore = "requires a private test desktop and the CEF sample client"]
fn cold_document_selection_includes_nested_links_and_paragraphs() {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetThreadDesktop(thread: u32) -> isize;
        fn GetUserObjectInformationW(
            handle: isize,
            index: i32,
            value: *mut c_void,
            size: u32,
            written: *mut u32,
        ) -> i32;
    }
    let mut name = [0u16; 256];
    let mut bytes = 0;
    unsafe {
        assert_ne!(
            GetUserObjectInformationW(
                GetThreadDesktop(GetCurrentThreadId()),
                2,
                name.as_mut_ptr().cast(),
                size_of_val(&name) as u32,
                &mut bytes,
            ),
            0
        );
    }
    assert!(String::from_utf16_lossy(&name).starts_with("WinTranslaterProbe"));
    let client = std::env::var_os("WINTRANSLATER_TEST_CEFCLIENT").expect("CEF sample executable");
    let token = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = std::env::temp_dir().join(format!("wintranslater-cef-fixture-{token}"));
    fs::create_dir(&directory).unwrap();
    let page = directory.join("fixture.html");
    fs::write(
        &page,
        r##"<!doctype html><meta charset="utf-8">
        <p><span id="s">omit Orchid</span> <a href="#">and</a></p><p id="e">pears omit</p>
        <script>requestAnimationFrame(()=>{
          const r=document.createRange();
          r.setStart(s.firstChild,5); r.setEnd(e.firstChild,5);
          getSelection().removeAllRanges(); getSelection().addRange(r);
          document.title='WinTranslater CEF fixture ready';
        });</script>"##,
    )
    .unwrap();
    struct OwnedClient(Child);
    impl Drop for OwnedClient {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = OwnedClient(
        Command::new(client)
            .arg(format!(
                "--url=file:///{}",
                page.display().to_string().replace('\\', "/")
            ))
            .arg(format!(
                "--cache-path={}",
                directory.join("cache").display()
            ))
            .args(["--disable-gpu", "--disable-background-networking"])
            .spawn()
            .unwrap(),
    );
    let mut window = (child.0.id(), HWND::default());
    unsafe extern "system" fn find(window: HWND, data: LPARAM) -> BOOL {
        let (pid, found) = unsafe { &mut *(data.0 as *mut (u32, HWND)) };
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
        if owner == *pid {
            let mut title = [0; 128];
            let n = unsafe { GetWindowTextW(window, &mut title) } as usize;
            if String::from_utf16_lossy(&title[..n]).contains("WinTranslater CEF fixture ready") {
                *found = window;
                return false.into();
            }
        }
        true.into()
    }
    let launch = Instant::now();
    while window.1.is_invalid() {
        assert!(
            launch.elapsed() < Duration::from_secs(12),
            "CEF startup timed out"
        );
        assert!(child.0.try_wait().unwrap().is_none(), "CEF exited");
        let _ = unsafe { EnumWindows(Some(find), LPARAM((&raw mut window) as isize)) };
        std::thread::sleep(Duration::from_millis(15));
    }
    let _apartment = Apartment::new().unwrap();
    let automation = create_automation().unwrap();
    let source = Source::from_window(window.1).unwrap();
    let renderers = renderer_windows(source);
    assert!(!renderers.is_empty(), "CEF renderer HWND");
    let cold = Instant::now();
    let text = read_with_retry(&automation, source, &renderers, &|| {
        cold.elapsed() < BROWSER_TIMEOUT
    });
    assert_eq!(text.as_deref(), Some("Orchid and\npears"));
    let _ = unsafe {
        PostMessageW(
            Some(window.1),
            WM_CLOSE,
            Default::default(),
            Default::default(),
        )
    };
    let stop = Instant::now();
    while child.0.try_wait().unwrap().is_none() && stop.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(30));
    }
    drop(child);
    let _ = fs::remove_dir_all(directory);
}
