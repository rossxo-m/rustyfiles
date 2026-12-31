//! The preview of a run: every step as a row (file, arrow, destination, the rule), each with a
//! checkbox. Nothing moves before "Uygula". The list is there at once; copies and unpacked archives join it as they are found.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rf_ui::{Icon, IconName as L, tokens::icon};
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::*;
use rf_core::organize::summary::show_path;
use rf_core::organize::{Dest, Plan, Rule, Step};
use rf_ui::{FluentBuilder as _, h_flex, v_flex};

use super::{Progress, RunSpec, Source};
use crate::t;
use crate::theme::{self, Palette};

enum State {
    Scanning,
    /// `folder_problem`: the folder could not be opened (gone, unplugged, no access).
    /// `opening`: how many of the files that have to be opened are looked at; `None` once the plan is whole.
    Ready { plan: Plan, checked: Vec<bool>, folder_problem: Option<String>, opening: Option<(usize, usize)> },
}

pub struct PreviewView {
    title: String,
    state: State,
    focus: FocusHandle,
    /// The row the keyboard is on.
    cursor: usize,
    scroll: UniformListScrollHandle,
    /// The user has ticked or unticked something: what joins the list later is not ticked by itself any more.
    touched: bool,
    /// When the files that had to be opened joined the list.
    joined: Option<Instant>,
    /// Set when the dialog goes away: a scan still running stops.
    cancel: Arc<AtomicBool>,
    _tasks: [Task<()>; 2],
}

impl Drop for PreviewView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl PreviewView {
    pub fn new(title: String, rules: Vec<Rule>, source: Source, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        // the folder is read and the plan made off the UI thread
        let protected = super::protected();
        let (tx, mut rx) = mpsc::unbounded::<Result<Progress, String>>();
        // (not among the app's other background work: thumbnails and the index of a new install kept it waiting)
        let work = cx.background_executor().spawn_blocking(move || {
            // (a folder that cannot be opened must not pass for "nothing matches")
            if let Source::Scan { root, .. } = &source
                && let Some(why) = rf_win::organize::folder_problem(root)
            {
                let _ = tx.unbounded_send(Err(why));
                return;
            }
            super::show_plan(&rules, &source, &protected, &|| flag.load(Ordering::Relaxed), &|p| {
                let _ = tx.unbounded_send(Ok(p));
            });
        });
        let show = cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut news = vec![first];
                while let Ok(p) = rx.try_recv() {
                    news.push(p);
                }
                let shown = this.update(cx, |v, cx| {
                    news.into_iter().for_each(|p| v.show(p));
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { title, state: State::Scanning, focus, cursor: 0, scroll: UniformListScrollHandle::new(), touched: false, joined: None, cancel, _tasks: [work, show] }
    }

    fn show(&mut self, news: Result<Progress, String>) {
        let (plan, opening) = match news {
            Ok(Progress::Opened(n)) => {
                if let State::Ready { opening: Some((done, _)), .. } = &mut self.state {
                    *done = n.max(*done);
                }
                return;
            }
            Ok(Progress::First(plan, n)) => (plan, Some((0, n))),
            Ok(Progress::Whole(plan)) => (plan, None),
            Err(why) => {
                self.state = State::Ready { plan: Plan::default(), checked: Vec::new(), folder_problem: Some(why), opening: None };
                return;
            }
        };
        let mut checked = vec![true; plan.steps.len()];
        if let State::Ready { plan: old, checked: ticks, .. } = &self.state {
            checked = keep_ticks(&old.steps, ticks, &plan.steps, self.touched);
            if plan.steps.len() != old.steps.len() {
                self.joined = Some(Instant::now());
            }
            // (the keyboard stays on the file it was on, and that on the screen)
            if self.cursor > 0 {
                self.cursor = old.steps.get(self.cursor).and_then(|was| plan.steps.iter().position(|s| s.source == was.source)).unwrap_or(0);
                self.scroll.scroll_to_item(self.cursor, ScrollStrategy::Nearest);
            }
        }
        self.state = State::Ready { plan, checked, folder_problem: None, opening };
    }

    /// "Looking for copies and unpacked archives: 12/51", while that goes on, and how much of it is done.
    fn looking(&self) -> Option<(String, f32)> {
        let State::Ready { opening: Some((done, n)), .. } = &self.state else { return None };
        let text = t!("Kopyalar ve çıkarılmış arşivler aranıyor: {done}/{n}").replace("{done}", &done.to_string()).replace("{n}", &n.to_string());
        Some((text, *done as f32 / (*n).max(1) as f32))
    }

    fn selected(&self) -> usize {
        match &self.state {
            State::Ready { checked, .. } => checked.iter().filter(|c| **c).count(),
            State::Scanning => 0,
        }
    }

    fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        if let State::Ready { checked, .. } = &mut self.state
            && let Some(c) = checked.get_mut(i)
        {
            *c = !*c;
            self.touched = true;
            cx.notify();
        }
    }

    fn set_all(&mut self, on: bool, cx: &mut Context<Self>) {
        if let State::Ready { checked, .. } = &mut self.state {
            checked.iter_mut().for_each(|c| *c = on);
            self.touched = true;
            cx.notify();
        }
    }

    /// All files of one rule at once (the buttons over the list).
    fn set_rule(&mut self, rule: &str, on: bool, cx: &mut Context<Self>) {
        if let State::Ready { plan, checked, .. } = &mut self.state {
            plan.steps.iter().zip(checked).filter(|(s, _)| s.rule_name == rule).for_each(|(_, c)| *c = on);
            self.touched = true;
            cx.notify();
        }
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // (not before the plan is whole, see `Progress::First`, nor with a press that was meant for the list before the last files joined it)
        let State::Ready { plan, checked, opening: None, .. } = &self.state else { return };
        if self.joined.is_some_and(|at| at.elapsed() < Duration::from_millis(600)) {
            return;
        }
        let steps: Vec<_> = plan.steps.iter().zip(checked).filter(|(_, on)| **on).map(|(s, _)| s.clone()).collect();
        if steps.is_empty() {
            return;
        }
        let label = self.title.clone();
        super::close(window, cx);
        super::start_run(RunSpec { steps, automatic: false, label, on_finished: None }, cx);
    }

    fn move_cursor(&mut self, by: isize, cx: &mut Context<Self>) {
        let State::Ready { plan, .. } = &self.state else { return };
        let n = plan.steps.len();
        if n == 0 {
            return;
        }
        self.cursor = (self.cursor as isize + by).clamp(0, n as isize - 1) as usize;
        self.scroll.scroll_to_item(self.cursor, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "escape" => super::close(window, cx),
            // (Enter on a focused button is that button's own click)
            "enter" if self.focus.is_focused(window) => self.apply(window, cx),
            "down" => self.move_cursor(1, cx),
            "up" => self.move_cursor(-1, cx),
            "pagedown" => self.move_cursor(10, cx),
            "pageup" => self.move_cursor(-10, cx),
            "space" if self.focus.is_focused(window) => self.toggle(self.cursor, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

fn checkbox_box(on: bool, p: &Palette) -> Div {
    div()
        .size(px(16.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(if on { p.accent } else { p.text_tertiary })
        .when(on, |d| d.bg(p.accent))
        .when(on, |d| d.child(Icon::new(L::Check).size(icon::XS).text_color(p.accent_text)))
}

fn button(id: &'static str, label: &'static str, primary: bool, enabled: bool, p: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(32.))
        .px_4()
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::RADIUS_SM)
        .text_sm()
        .tab_index(0)
        .when(primary, |d| d.bg(p.accent).text_color(p.accent_text).border_2().border_color(transparent_black()))
        .when(!primary, |d| d.bg(p.hover).border_1().border_color(p.border))
        .when(enabled && primary, |d| d.cursor_pointer().hover(|s| p.dialog_primary_hover(s)).active(|s| s.bg(p.dialog_colored_button(p.accent, true))))
        .when(enabled && !primary, |d| d.cursor_pointer().hover(|s| s.bg(p.dialog_button_hover())).active(|s| s.bg(p.dialog_button_pressed())))
        .when(!enabled, |d| d.opacity(0.45))
        .child(label)
}

/// The ticks for the steps of `new`, which take the place of the `old` ones while the user looks at them. A file that was in the list keeps
/// its tick. One that joins it is ticked like all others, but not once the user has chosen: it would go without having been seen.
fn keep_ticks(old: &[Step], ticks: &[bool], new: &[Step], touched: bool) -> Vec<bool> {
    let was: HashMap<&Path, bool> = old.iter().map(|s| s.source.as_path()).zip(ticks.iter().copied()).collect();
    new.iter().map(|s| was.get(s.source.as_path()).copied().unwrap_or(!touched)).collect()
}

/// The rules that have files in the plan, in the order of their first file: name, files, how many of them are ticked.
fn by_rule(steps: &[Step], checked: &[bool]) -> Vec<(String, usize, usize)> {
    let mut out: Vec<(String, usize, usize)> = Vec::new();
    for (s, on) in steps.iter().zip(checked) {
        let i = out.iter().position(|(n, ..)| *n == s.rule_name).unwrap_or_else(|| {
            out.push((s.rule_name.clone(), 0, 0));
            out.len() - 1
        });
        out[i].1 += 1;
        out[i].2 += usize::from(*on);
    }
    out
}

/// The notes under the list: rules that could not work, files that were skipped (grouped by reason,
/// with the first names).
fn notes(plan: &Plan) -> Vec<String> {
    let mut v = Vec::new();
    for (_, name) in &plan.loops {
        v.push(format!("«{name}»: {}", t!("kural kendi sonucunu yeniden yakalıyor; atlandı. Koşulu, yeni ad artık uymayacak şekilde daraltın (örneğin ad \"IMG\" ile başlasın) ya da dosyaları başka bir klasöre gönderin.")));
    }
    for (_, name, why) in &plan.unusable {
        let why = match why {
            rf_core::organize::Unusable::Problem(p) => crate::i18n::td(p.text()),
            rf_core::organize::Unusable::Refused(r) => crate::i18n::td(r.text()),
        };
        v.push(format!("«{name}»: {why}"));
    }
    let mut groups: Vec<(rf_core::organize::SkipReason, Vec<String>)> = Vec::new();
    for s in &plan.skipped {
        let name = s.source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match groups.iter_mut().find(|(r, _)| *r == s.reason) {
            Some((_, names)) => names.push(name),
            None => groups.push((s.reason, vec![name])),
        }
    }
    for (reason, names) in groups {
        let mut shown = names.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        if names.len() > 3 {
            shown.push_str(&format!(" +{}", names.len() - 3));
        }
        v.push(format!("{} ({}): {shown}", super::plural(names.len(), t!("1 dosya atlandı"), t!("{n} dosya atlandı")), crate::i18n::td(reason.text())));
    }
    v
}

impl Render for PreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let home = super::home();

        let (total, selected) = match &self.state {
            State::Ready { plan, .. } => (plan.steps.len(), self.selected()),
            State::Scanning => (0, 0),
        };
        let looking = self.looking();
        let subtitle: String = match (&self.state, &looking) {
            (State::Ready { .. }, Some((text, _))) if total == 0 => text.clone(),
            (State::Ready { .. }, Some((text, _))) => format!("{} · {text}", crate::i18n::items(total)),
            (State::Scanning, _) => t!("Dosyalar taranıyor…").to_string(),
            (State::Ready { .. }, None) if total == 0 => t!("Düzenlenecek dosya yok").to_string(),
            (State::Ready { .. }, None) => crate::i18n::items(total),
        };

        let header = h_flex()
            .px_4()
            .py_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(p.divider)
            .child(Icon::new(L::WandSparkles).size(icon::LG).text_color(p.text_secondary))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).overflow_hidden().text_ellipsis().whitespace_nowrap().child(format!("{}: {}", t!("Klasörü düzenle"), self.title)))
                    .child(div().text_xs().text_color(p.text_secondary).child(subtitle)),
            )
            .child(
                div()
                    .id("pv-close")
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::RADIUS_SM)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .tab_index(0)
                    .child(Icon::new(L::X).size(icon::SM))
                    .on_click(cx.listener(|_, _, window, cx| super::close(window, cx))),
            );

        let body: AnyElement = match &self.state {
            State::Scanning => div().flex_1().flex().items_center().justify_center().text_sm().text_color(p.text_secondary).child(t!("Dosyalar taranıyor…")).into_any_element(),
            State::Ready { folder_problem: Some(why), .. } => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_1()
                .px_6()
                .text_sm()
                .text_color(p.danger)
                .child(div().child(t!("Klasör bulunamadı ya da açılamadı.")))
                .child(div().text_xs().child(why.clone()))
                .into_any_element(),
            State::Ready { plan, opening: Some(_), .. } if plan.steps.is_empty() => div().flex_1().flex().items_center().justify_center().text_sm().text_color(p.text_secondary).children(looking.as_ref().map(|(text, _)| text.clone())).into_any_element(),
            State::Ready { plan, .. } if plan.steps.is_empty() => {
                let mut lines = vec![t!("Kurallara uyan, yerinden oynatılacak bir dosya yok.").to_string()];
                if plan.in_place > 0 {
                    lines.push(super::plural(plan.in_place, t!("1 dosya zaten olması gereken yerde"), t!("{n} dosya zaten olması gereken yerde")));
                }
                v_flex().flex_1().items_center().justify_center().gap_1().text_sm().text_color(p.text_secondary).children(lines.into_iter().map(|l| div().child(l))).into_any_element()
            }
            State::Ready { plan, checked, .. } => {
                let rules = by_rule(&plan.steps, checked);
                let head = h_flex()
                    .px_4()
                    .py_1()
                    .gap_3()
                    .text_xs()
                    .text_color(p.text_secondary)
                    .border_b_1()
                    .border_color(p.divider)
                    .child(div().w(px(16.)))
                    .child(div().flex_1().child(t!("Dosya")))
                    .child(div().w(px(14.)))
                    .child(div().flex_1().child(t!("Hedef")))
                    .child(div().w(px(120.)).child(t!("Kural")));
                let chips = (rules.len() > 1).then(|| {
                    h_flex().flex_wrap().px_4().py_2().gap_1p5().border_b_1().border_color(p.divider).children(rules.into_iter().enumerate().map(|(i, (name, files, ticked))| {
                        let on = ticked == files;
                        let label = if on || ticked == 0 { format!("{name} · {files}") } else { format!("{name} · {ticked}/{files}") };
                        h_flex()
                            .id(("pv-chip", i))
                            .px_2()
                            .py_1()
                            .gap_1p5()
                            .items_center()
                            .rounded(theme::RADIUS_SM)
                            .border_1()
                            .border_color(if ticked > 0 { p.accent } else { p.border })
                            .text_xs()
                            .cursor_pointer()
                            .tab_index(0)
                            .hover(|s| s.bg(p.hover))
                            .when(ticked == 0, |d| d.opacity(0.6))
                            .when(on, |d| d.child(Icon::new(L::Check).size(icon::XS).text_color(p.accent)))
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_rule(&name, !on, cx)))
                    }))
                });
                let list = uniform_list(
                    "pv-rows",
                    total,
                    cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                        let p = Palette::for_window(window);
                        let home = super::home();
                        let State::Ready { plan, checked, .. } = &this.state else { return Vec::new() };
                        range
                            .map(|i| {
                                let step = &plan.steps[i];
                                let on = checked[i];
                                let name = step.source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                                let from_dir = step.source.parent().map(|d| show_path(d, home.as_deref())).unwrap_or_default();
                                let (to_name, to_dir, recycle) = match &step.dest {
                                    Dest::Move(d) => (
                                        d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                                        d.parent().map(|d| show_path(d, home.as_deref())).unwrap_or_default(),
                                        false,
                                    ),
                                    Dest::Recycle => (
                                        t!("Geri Dönüşüm Kutusu").to_string(),
                                        step.kept.as_deref().map(|k| t!("Kalan: {x}").replace("{x}", &show_path(k, home.as_deref()))).unwrap_or_default(),
                                        true,
                                    ),
                                };
                                // (the full destination is in the tooltip: a long name is cut at the end, and
                                // the number a clash adds, " (2)", sits there)
                                let full = match &step.dest {
                                    Dest::Move(d) => d.display().to_string(),
                                    Dest::Recycle => String::new(),
                                };
                                h_flex()
                                    .id(("pv-row", i))
                                    .w_full()
                                    .h(px(44.))
                                    .when(!full.is_empty(), |d| d.tooltip(move |_, cx| rf_ui::tooltip::text(&full, cx)))
                                    .px_3()
                                    .gap_3()
                                    .items_center()
                                    .rounded(theme::RADIUS_SM)
                                    .cursor_pointer()
                                    .when(i == this.cursor, |d| d.bg(p.hover))
                                    .when(!on, |d| d.opacity(0.5))
                                    .child(checkbox_box(on, &p))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(div().text_sm().overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
                                            .child(div().text_xs().text_color(p.text_tertiary).overflow_hidden().text_ellipsis().whitespace_nowrap().child(from_dir)),
                                    )
                                    .child(Icon::new(L::ArrowRight).size(icon::SM).text_color(p.text_tertiary))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                h_flex()
                                                    .gap_1()
                                                    .items_center()
                                                    .text_sm()
                                                    .when(recycle, |d| d.text_color(p.danger))
                                                    .when(recycle, |d| d.child(Icon::new(L::Trash).size(px(13.))))
                                                    .child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(to_name)),
                                            )
                                            .child(div().text_xs().text_color(p.text_tertiary).overflow_hidden().text_ellipsis().whitespace_nowrap().child(to_dir)),
                                    )
                                    .child(div().id(("pv-rule", i)).w(px(120.)).flex_shrink_0().text_xs().text_color(p.text_secondary).overflow_hidden().text_ellipsis().whitespace_nowrap().child(step.rule_name.clone()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.cursor = i;
                                        this.toggle(i, cx);
                                    }))
                                    .into_any_element()
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .p_1p5();
                v_flex().flex_1().min_h_0().children(chips).child(head).child(list).into_any_element()
            }
        };

        let note_lines = match &self.state {
            State::Ready { plan, .. } => notes(plan),
            State::Scanning => Vec::new(),
        };
        let notes_box = (!note_lines.is_empty()).then(|| {
            v_flex()
                .max_h(px(96.))
                .overflow_hidden()
                .px_4()
                .py_2()
                .gap_0p5()
                .bg(p.danger.opacity(0.10))
                .text_xs()
                .text_color(p.danger)
                .children(note_lines.into_iter().take(5).map(|n| h_flex().gap_1().items_start().child(Icon::new(L::TriangleAlert).size(icon::XS)).child(div().child(n))))
        });

        let ready = matches!(self.state, State::Ready { .. });
        // with nothing to do the dialog only closes
        let whole = looking.is_none();
        let nothing_to_do = ready && total == 0 && whole;
        let status = if ready { format!("{selected} / {total} {}", t!("seçili")) } else { String::new() };
        let all_on = total > 0 && selected == total;
        let footer = h_flex()
            .px_4()
            .py_3()
            .gap_2()
            .items_center()
            .border_t_1()
            .border_color(p.divider)
            .child(div().text_sm().text_color(p.text_secondary).child(status))
            .when(total > 1, |d| {
                d.child(
                    div()
                        .id("pv-all")
                        .px_2()
                        .py_1()
                        .rounded(theme::RADIUS_SM)
                        .text_sm()
                        .text_color(p.accent)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.hover))
                        .tab_index(0)
                        .child(if all_on { t!("Hiçbirini seçme") } else { t!("Tümünü seç") })
                        .on_click(cx.listener(move |this, _, _, cx| this.set_all(!all_on, cx))),
                )
            })
            .child(div().flex_1())
            .child(button("pv-cancel", if nothing_to_do { t!("Kapat") } else { t!("İptal") }, false, true, &p).on_click(cx.listener(|_, _, window, cx| super::close(window, cx))))
            .child(button("pv-apply", t!("Uygula"), true, selected > 0 && whole, &p).on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))));

        let _ = home;
        div()
            .id("organizer-preview")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.35))
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| this.on_key(ev, window, cx)))
            .child(
                v_flex()
                    .w(px(820.))
                    .max_w(relative(0.95))
                    .h(px(560.))
                    .max_h(relative(0.9))
                    .rounded(theme::RADIUS)
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(p.border)
                    .shadow_lg()
                    .overflow_hidden()
                    .text_color(p.text)
                    .child(header)
                    .children(looking.map(|(_, part)| div().h(px(2.)).w(relative(part)).flex_shrink_0().bg(p.accent)))
                    .child(body)
                    .children(notes_box)
                    .child(footer)
                    .with_animation("organizer-preview-in", Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()), |el, t| el.opacity(t).mt(px(10. * (1. - t)))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Dest, Step, by_rule, keep_ticks};

    #[test]
    fn the_buttons_over_the_list_count_the_files_of_each_rule() {
        let step = |rule: &str| Step { source: "a".into(), dest: Dest::Recycle, rule_id: 0, rule_name: rule.into(), root: "r".into(), subfolders: false, size: 0, modified_ms: 0, kept: None };
        let steps = [step("Copies"), step("By kind"), step("Copies")];
        assert_eq!(by_rule(&steps, &[true, false, false]), [("Copies".to_string(), 2, 1), ("By kind".to_string(), 1, 0)]);
        assert!(by_rule(&[], &[]).is_empty());
    }

    #[test]
    fn what_joins_the_list_later_is_ticked_only_while_the_user_has_chosen_nothing() {
        let step = |file: &str| Step { source: file.into(), dest: Dest::Recycle, rule_id: 0, rule_name: String::new(), root: "r".into(), subfolders: false, size: 0, modified_ms: 0, kept: None };
        let (old, new) = ([step("a.exe"), step("b.exe")], [step("a.zip"), step("a.exe"), step("b.exe")]);
        assert_eq!(keep_ticks(&old, &[true, true], &new, false), [true, true, true]);
        assert_eq!(keep_ticks(&old, &[true, false], &new, true), [false, true, false]);
        assert_eq!(keep_ticks(&[], &[], &new, false), [true, true, true]);
    }
}
