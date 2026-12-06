//! Streaming text shimmer for WinUI TextBlocks.
//!
//! "Thinking" placeholders flow with a full aurora wave, while streamed tokens
//! light up only the newly arrived trailing characters and smoothly settle back
//! to the theme's normal foreground color.
use super::bindings::{
    Brush, DependencyObject, DependencyProperty, Inline, InlineCollection, Run, TextBlock,
    XamlReader,
};
use std::{ffi::c_void, fmt::Write};
use windows_core::{
    HRESULT, HSTRING, IInspectable_Vtbl, Interface, Result, RuntimeName, RuntimeType,
};

type Raw = *mut c_void;
// Public interfaces from Microsoft.UI.Xaml.Media.Animation in Microsoft.UI.Xaml.winmd.
windows_core::imp::define_interface!(
    Storyboard,
    StoryboardVtable,
    0x04d41bb3_8721_519e_8e53_fb8b34920305
);
#[repr(C)]
pub struct StoryboardVtable {
    base: IInspectable_Vtbl,
    children: unsafe extern "system" fn(Raw, *mut Raw) -> HRESULT,
    seek: usize,
    stop: unsafe extern "system" fn(Raw) -> HRESULT,
    begin: unsafe extern "system" fn(Raw) -> HRESULT,
}
impl RuntimeName for Storyboard {
    const NAME: &'static str = "Microsoft.UI.Xaml.Media.Animation.Storyboard";
}
windows_core::imp::define_interface!(
    StoryboardStatics,
    StaticsVtable,
    0xdd18519b_d4e4_597d_a0b7_655ebdd35efa
);
#[repr(C)]
pub struct StaticsVtable {
    base: IInspectable_Vtbl,
    property_accessors: [usize; 6],
    set_target: unsafe extern "system" fn(Raw, Raw, Raw) -> HRESULT,
}
windows_core::imp::define_interface!(
    Timeline,
    IInspectable_Vtbl,
    0xd0f9b330_cc2a_5b05_9786_2da4c6584581
);
impl RuntimeType for Timeline {
    const SIGNATURE: windows_core::imp::ConstBuffer = windows_core::imp::ConstBuffer::from_slice(
        b"rc(Microsoft.UI.Xaml.Media.Animation.Timeline;{d0f9b330-cc2a-5b05-9786-2da4c6584581})",
    );
}

const THINKING_TEXT: &str = "正在思考…";
const TAIL_CHAR_WINDOW: usize = 10;

struct Board(Storyboard);
impl Drop for Board {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.0.vtable().stop)(self.0.as_raw());
        }
    }
}

enum Mode {
    Wave(Board),
    Trailing {
        boards: Vec<Board>,
        last_chars: usize,
    },
}

pub(super) struct Shimmer {
    dark: bool,
    mode: Mode,
}

fn effects_enabled() -> bool {
    #[repr(C)]
    struct HighContrast {
        size: u32,
        flags: u32,
        scheme: *mut u16,
    }
    windows_core::link!("user32.dll" "system" fn SystemParametersInfoW(action: u32, parameter: u32, value: Raw, flags: u32) -> i32);
    let mut contrast = HighContrast {
        size: size_of::<HighContrast>() as u32,
        flags: 0,
        scheme: std::ptr::null_mut(),
    };
    let mut motion = 0i32;
    unsafe {
        SystemParametersInfoW(0x42, contrast.size, (&raw mut contrast).cast(), 0) != 0
            && contrast.flags & 1 == 0
            && SystemParametersInfoW(0x1042, 0, (&raw mut motion).cast(), 0) != 0
            && motion != 0
    }
}

pub(super) fn plain_text(text: &TextBlock) -> Result<String> {
    unsafe {
        let table = *(text.as_raw() as *const *const usize);
        let getter: unsafe extern "system" fn(Raw, *mut Raw) -> HRESULT =
            std::mem::transmute_copy(&*table.add(6 + 20));
        let mut raw = std::ptr::null_mut();
        getter(text.as_raw(), &mut raw).ok()?;
        let hstring: HSTRING = std::mem::transmute(raw);
        Ok(hstring.to_string_lossy())
    }
}

fn inlines(text: &TextBlock) -> Result<InlineCollection> {
    unsafe {
        let table = *(text.as_raw() as *const *const usize);
        let getter: unsafe extern "system" fn(Raw, *mut Raw) -> HRESULT =
            std::mem::transmute_copy(&*table.add(6 + 22));
        let mut raw = std::ptr::null_mut();
        getter(text.as_raw(), &mut raw).ok()?;
        windows_core::imp::Type::from_abi(raw)
    }
}

fn clear_foreground(text: &TextBlock) -> Result<()> {
    let property: DependencyProperty = TextBlock::ForegroundProperty()?;
    text.cast::<DependencyObject>()?.ClearValue(&property)
}

fn start_board(storyboard_xaml: &str, target: &DependencyObject) -> Result<Board> {
    let board = XamlReader::Load(storyboard_xaml)?.cast::<Storyboard>()?;
    let factory = windows_core::imp::load_factory::<Storyboard, StoryboardStatics>()?;
    unsafe {
        let mut raw = std::ptr::null_mut();
        (board.vtable().children)(board.as_raw(), &mut raw).ok()?;
        let children: windows_collections::IVector<Timeline> = Interface::from_raw(raw);
        for index in 0..children.Size()? {
            let animation = children.GetAt(index)?;
            (factory.vtable().set_target)(factory.as_raw(), animation.as_raw(), target.as_raw())
                .ok()?;
        }
        (board.vtable().begin)(board.as_raw()).ok()?;
    }
    Ok(Board(board))
}

fn start_wave(text: &TextBlock, dark: bool) -> Result<Board> {
    let colors = if dark {
        [
            "#38BDF8", "#60A5FA", "#818CF8", "#A78BFA", "#E879F9", "#FB7185", "#E879F9", "#A78BFA",
            "#818CF8", "#60A5FA",
        ]
    } else {
        [
            "#0284C7", "#2563EB", "#4F46E5", "#7C3AED", "#C026D3", "#E11D48", "#C026D3", "#7C3AED",
            "#4F46E5", "#2563EB",
        ]
    };
    let mut gradient = String::from(
        r#"<LinearGradientBrush xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" MappingMode="Absolute" StartPoint="0,0" EndPoint="260,52" SpreadMethod="Repeat">"#,
    );
    let mut storyboard = String::from(
        r#"<Storyboard xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" RepeatBehavior="Forever">"#,
    );
    for stop in 0..=colors.len() {
        let color = colors[stop % colors.len()];
        let offset = stop as f64 / colors.len() as f64;
        write!(
            gradient,
            r#"<GradientStop Color="{color}" Offset="{offset}"/>"#
        )
        .unwrap();
        write!(
            storyboard,
            r#"<ColorAnimationUsingKeyFrames Storyboard.TargetProperty="(GradientBrush.GradientStops)[{stop}].(GradientStop.Color)" EnableDependentAnimation="True">"#
        )
        .unwrap();
        for step in 0..=colors.len() {
            let color = colors[(stop + colors.len() - step) % colors.len()];
            let ms = step * 220;
            write!(
                storyboard,
                r#"<LinearColorKeyFrame KeyTime="0:0:{}.{:03}" Value="{color}"/>"#,
                ms / 1000,
                ms % 1000
            )
            .unwrap();
        }
        storyboard.push_str("</ColorAnimationUsingKeyFrames>");
    }
    gradient.push_str("</LinearGradientBrush>");
    storyboard.push_str("</Storyboard>");
    let brush = XamlReader::Load(&gradient)?.cast::<Brush>()?;
    let board = start_board(&storyboard, &brush.cast::<DependencyObject>()?)?;
    text.SetForeground(&brush)?;
    Ok(board)
}

fn split_tail_slices(value: &str) -> (&str, [Option<(&str, &'static str, &'static str, u32)>; 4]) {
    let total = value.chars().count();
    let tail_chars = total.min(TAIL_CHAR_WINDOW);
    let settled_end = value
        .char_indices()
        .nth(total - tail_chars)
        .map_or(value.len(), |(idx, _)| idx);
    let settled = &value[..settled_end];
    let tail = &value[settled_end..];
    // Split the newest <= 10 characters into up to 4 segments from oldest (cool)
    // to tip (bright aurora), each smoothly settling back to normal text.
    let offsets: Vec<usize> = tail
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(tail.len()))
        .collect();
    let n = offsets.len().saturating_sub(1);
    let mut slices = [None; 4];
    if n == 0 {
        return (settled, slices);
    }
    // Distribute segments from the tip backward: tip=2 chars, pre-tip=2, mid=3, fade=3.
    let caps = [2usize, 2, 3, 3];
    let mut end = n;
    let mut pos = 3isize;
    for cap in caps {
        if end == 0 || pos < 0 {
            break;
        }
        let start = end.saturating_sub(cap);
        slices[pos as usize] = Some((
            &tail[offsets[start]..offsets[end]],
            "", // filled by theme palette below
            "",
            0,
        ));
        end = start;
        pos -= 1;
    }
    (settled, slices)
}

fn apply_trailing(text: &TextBlock, value: &str, dark: bool) -> Result<(Vec<Board>, usize)> {
    let _ = clear_foreground(text);
    let collection = inlines(text)?;
    collection.Clear()?;
    let (settled, raw_slices) = split_tail_slices(value);
    if !settled.is_empty() {
        let run = Run::new()?;
        run.SetText(settled)?;
        collection.Append(&run.cast::<Inline>()?)?;
    }
    let palette = if dark {
        [
            ("#60A5FA", "#F3F4F6", 380u32),
            ("#A78BFA", "#F3F4F6", 500u32),
            ("#E879F9", "#F3F4F6", 620u32),
            ("#38BDF8", "#F3F4F6", 740u32),
        ]
    } else {
        [
            ("#4353F0", "#1A1D21", 380u32),
            ("#7C3AED", "#1A1D21", 500u32),
            ("#C026D3", "#1A1D21", 620u32),
            ("#E11D48", "#1A1D21", 740u32),
        ]
    };
    let mut boards = Vec::new();
    for (idx, item) in raw_slices.into_iter().enumerate() {
        let Some((slice, _, _, _)) = item else {
            continue;
        };
        let (from_hex, to_hex, ms) = palette[idx];
        let run_xaml = format!(
            r#"<Run xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" Foreground="{from_hex}"/>"#
        );
        let run = XamlReader::Load(&run_xaml)?.cast::<Run>()?;
        run.SetText(slice)?;
        collection.Append(&run.cast::<Inline>()?)?;
        let anim_xaml = format!(
            r#"<Storyboard xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"><ColorAnimation From="{from_hex}" To="{to_hex}" Duration="0:0:0.{ms:03}" Storyboard.TargetProperty="(TextElement.Foreground).(SolidColorBrush.Color)" EnableDependentAnimation="True"><ColorAnimation.EasingFunction><CubicEase EasingMode="EaseOut"/></ColorAnimation.EasingFunction></ColorAnimation></Storyboard>"#
        );
        if let Ok(board) = start_board(&anim_xaml, &run.cast::<DependencyObject>()?) {
            boards.push(board);
        }
    }
    Ok((boards, value.chars().count()))
}

impl Shimmer {
    pub(super) fn start(text: &TextBlock, dark: bool) -> Result<Option<Self>> {
        if !effects_enabled() {
            return Ok(None);
        }
        let value = plain_text(text).unwrap_or_default();
        if value == THINKING_TEXT {
            let board = start_wave(text, dark)?;
            Ok(Some(Self {
                dark,
                mode: Mode::Wave(board),
            }))
        } else {
            let (boards, last_chars) = apply_trailing(text, &value, dark)?;
            Ok(Some(Self {
                dark,
                mode: Mode::Trailing { boards, last_chars },
            }))
        }
    }

    pub(super) fn sync_text(&mut self, text: &TextBlock, value: &str) -> Result<()> {
        if !effects_enabled() {
            return Ok(());
        }
        if value == THINKING_TEXT {
            if !matches!(self.mode, Mode::Wave(_)) {
                let board = start_wave(text, self.dark)?;
                self.mode = Mode::Wave(board);
            }
            return Ok(());
        }
        let chars = value.chars().count();
        if let Mode::Trailing { last_chars, .. } = self.mode
            && last_chars == chars
        {
            return Ok(());
        }
        let (boards, last_chars) = apply_trailing(text, value, self.dark)?;
        self.mode = Mode::Trailing { boards, last_chars };
        Ok(())
    }
}
