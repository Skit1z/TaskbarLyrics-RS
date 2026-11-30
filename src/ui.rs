//! 歌词覆盖层渲染：双行（当前行逐词卡拉OK高亮 + 翻译/下一行预览）。

use std::sync::Arc;
use std::time::Duration;

use gpui_kit as gpui;
use gpui_kit::{px, rgba, rgb, Context, IntoElement, ParentElement, Styled, Window};

use crate::lyrics::{Line, Lyrics, Word};
use crate::{netease, overlay, smtc};

// 配色：随系统深浅色主题切换（任务栏跟随系统主题）
struct Palette {
    unsung: u32,
    sung: u32,
    dim: u32,
}

const ALPHA_DIM: u32 = 0xCC;
const FONT: &str = "Microsoft YaHei UI";
const TEXT_SIZE_PX: f32 = 14.0;
const SUB_SIZE_PX: f32 = 11.5;

fn palette(light: bool) -> Palette {
    if light {
        Palette {
            unsung: 0x2B2B2B,
            sung: 0xC4302B,
            dim: 0x6E6E6E,
        }
    } else {
        Palette {
            unsung: 0xEDEDED,
            sung: 0xEC4141,
            dim: 0x9A9A9A,
        }
    }
}

/// 读系统"应用使用浅色模式"设置（任务栏配色跟随它）。
fn system_uses_light_theme() -> bool {
    use windows::core::{PCWSTR, HSTRING};
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let subkey = HSTRING::from("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let name = HSTRING::from("AppsUseLightTheme");
    let mut value: u32 = 0;
    let mut size = 4u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut _ as _),
            Some(&mut size),
        )
    };
    ok.is_ok() && value == 1
}

const POLL_MS: u64 = 300;
const REPOSITION_EVERY_TICKS: u32 = 8; // ~2.4s 重对齐任务栏一次

pub struct LyricOverlay {
    track: Option<smtc::TrackSnapshot>,
    lyrics: Option<Arc<Lyrics>>,
    lyrics_key: String,
    fetching: bool,
    pure_music: bool,
    tick: u32,
    overlay_pinned: bool,
    light_ui: bool,
}

struct FetchRequest {
    key: String,
    title: String,
    artist: String,
    song_id: Option<u64>,
}

impl LyricOverlay {
    pub fn new() -> Self {
        Self {
            track: None,
            lyrics: None,
            lyrics_key: String::new(),
            fetching: false,
            pure_music: false,
            tick: 0,
            overlay_pinned: false,
            light_ui: false,
        }
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut smtc: Option<smtc::Smtc> = None;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(POLL_MS))
                    .await;

                if smtc.is_none() {
                    smtc = smtc::Smtc::connect().await.ok();
                }

                // SMTC 读取是真异步（windows-future Completed+waker），直接 await 不阻塞 UI
                let snapshot = match &smtc {
                    Some(s) => s.poll().await,
                    None => None,
                };

                let fetch = this
                    .update(cx, |state, cx| state.poll_tick(snapshot, cx))
                    .ok()
                    .flatten();

                if let Some(req) = fetch {
                    // 重活放后台执行器（手册 9.4）
                    let lyrics = cx
                        .background_executor()
                        .spawn(async move {
                            netease::fetch_lyrics_blocking(&req.title, &req.artist, req.song_id)
                        })
                        .await;
                    let _ = this.update(cx, |state, cx| state.set_lyrics(&req.key, lyrics, cx));
                }
            }
        })
        .detach();
    }

    /// 一次轮询：维护窗口位置、吸收快照、判断是否需要取词。返回取词请求。
    fn poll_tick(
        &mut self,
        snapshot: Option<smtc::TrackSnapshot>,
        cx: &mut Context<Self>,
    ) -> Option<FetchRequest> {
        self.tick = self.tick.wrapping_add(1);

        if !self.overlay_pinned || self.tick % REPOSITION_EVERY_TICKS == 0 {
            if overlay::apply_overlay(crate::OVERLAY_TITLE, crate::OVERLAY_WIDTH_PX) {
                self.overlay_pinned = true;
            }
            self.light_ui = system_uses_light_theme();
        }

        match snapshot {
            Some(track) => {
                let key = track.key();
                let song_changed = self.track.as_ref().map(|t| t.key()).as_ref() != Some(&key);
                self.track = Some(track);

                if song_changed {
                    self.lyrics = None;
                    self.pure_music = false;
                    self.lyrics_key = key.clone();
                    self.fetching = true;
                    let track = self.track.as_ref().expect("just set").clone();
                    return Some(FetchRequest {
                        key,
                        title: track.title,
                        artist: track.artist,
                        song_id: track.song_id,
                    });
                }
            }
            None => {
                self.track = None;
                self.lyrics = None;
                self.pure_music = false;
                self.lyrics_key.clear();
                self.fetching = false;
            }
        }

        cx.notify();
        None
    }

    fn set_lyrics(&mut self, key: &str, lyrics: Option<Lyrics>, cx: &mut Context<Self>) {
        if self.lyrics_key == key && self.fetching {
            self.pure_music = lyrics
                .as_ref()
                .map(|l| l.is_pure_music())
                .unwrap_or(false);
            self.lyrics = lyrics.map(Arc::new);
            self.fetching = false;
            cx.notify();
        }
    }
}

impl gpui::Render for LyricOverlay {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let track = self.track.clone();
        let lyrics = self.lyrics.clone();

        let mut root = gpui::div()
            .flex()
            .flex_col()
            .justify_center()
            .overflow_hidden()
            .h_full()
            .w_full()
            .pl_3()
            .font_family(FONT);

        if let (Some(track), Some(lyrics)) = (track.as_ref(), lyrics.as_ref()) {
            let pal = palette(self.light_ui);
            if lyrics.is_pure_music() {
                root = root.child(
                    gpui::div()
                        .text_size(px(TEXT_SIZE_PX))
                        .line_height(px(18.0))
                        .text_color(rgba(pal.unsung << 8 | ALPHA_DIM))
                        .child("纯音乐"),
                );
            } else {
                let pos = track.effective_position_ms();
                if let Some(line) = lyrics.line_at(pos) {
                    root = root.child(render_karaoke_line(lyrics.word_level, line, pos, &pal));

                    let sub = line
                        .translation
                        .clone()
                        .or_else(|| lyrics.next_line(pos).map(|l| plain_text(&l.words)));
                    if let Some(sub) = sub.filter(|s| !s.is_empty()) {
                        root = root.child(
                            gpui::div()
                                .text_size(px(SUB_SIZE_PX))
                                .line_height(px(15.0))
                                .text_color(rgba(pal.dim << 8 | ALPHA_DIM))
                                .overflow_hidden()
                                .child(sub),
                        );
                    }
                } else if let Some(first) = lyrics.lines.first() {
                    // 前奏：显示第一行（灰）
                    root = root.child(
                        gpui::div()
                            .text_size(px(TEXT_SIZE_PX))
                            .line_height(px(18.0))
                            .text_color(rgba(pal.dim << 8 | ALPHA_DIM))
                            .overflow_hidden()
                            .child(plain_text(&first.words)),
                    );
                }
            }
        } else {
            let pal = palette(self.light_ui);
            let placeholder = match track.as_ref() {
                Some(t) => {
                    if self.fetching {
                        format!("{} - {}　·　找歌词中", t.title, t.artist)
                    } else {
                        format!("{} - {}　·　暂无歌词", t.title, t.artist)
                    }
                }
                None => "等待播放…".to_string(),
            };
            root = root.child(
                gpui::div()
                    .text_size(px(TEXT_SIZE_PX))
                    .line_height(px(18.0))
                    .text_color(rgba(pal.unsung << 8 | ALPHA_DIM))
                    .overflow_hidden()
                    .child(placeholder),
            );
        }

        root
    }
}

fn plain_text(words: &[Word]) -> String {
    words.iter().map(|w| w.text.as_str()).collect()
}

/// 当前行：逐词卡拉OK（YRC 多词）或整行变色（LRC / 单词行）。
fn render_karaoke_line(word_level: bool, line: &Line, pos_ms: u64, pal: &Palette) -> gpui::AnyElement {
    let mut row = gpui::div()
        .flex()
        .flex_row()
        .overflow_hidden()
        .text_size(px(TEXT_SIZE_PX))
        .line_height(px(18.0));

    if word_level && line.words.len() > 1 {
        for word in &line.words {
            let sung = pos_ms >= word.end_ms;
            let active = pos_ms >= word.start_ms && !sung;
            let color = if sung || active { pal.sung } else { pal.unsung };
            row = row.child(
                gpui::div()
                    .flex_none()
                    .text_color(rgb(color))
                    .child(word.text.clone()),
            );
        }
    } else {
        let text = plain_text(&line.words);
        let color = if pos_ms >= line.start_ms {
            pal.sung
        } else {
            pal.unsung
        };
        row = row.child(
            gpui::div()
                .flex_none()
                .text_color(rgb(color))
                .child(text),
        );
    }

    row.into_any_element()
}
