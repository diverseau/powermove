//! Window tabs on Windows (Settings › General › Open Projects In: Tabs), as
//! AppKit's window tab group is on macOS: the editor windows of a group
//! share one frame and only the selected one shows; the others are hidden
//! (out of the taskbar and Alt+Tab, as a background tab is), and follow the
//! shown one as it moves or resizes. The toolbar's strip draws the group's
//! tabs (`crate::toolbar`).
//!
//! Windows are known by their handles (`NativeWindow::hwnd`).
use std::cell::RefCell;
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, IsWindow, IsWindowVisible, SW_HIDE, SW_SHOWMAXIMIZED,
    SW_SHOWNA, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SetForegroundWindow,
    SetWindowPlacement, ShowWindow, WINDOWPLACEMENT,
};

thread_local! {
    /// Each group's windows in their tab order; a lone window is in none.
    static GROUPS: RefCell<Vec<Vec<isize>>> = const { RefCell::new(Vec::new()) };
}

fn h(hwnd: isize) -> HWND {
    hwnd as HWND
}
fn visible(hwnd: isize) -> bool {
    // SAFETY: a plain query; a stale handle answers false.
    unsafe { IsWindowVisible(h(hwnd)) != 0 }
}
fn placement(hwnd: isize) -> Option<WINDOWPLACEMENT> {
    let mut p = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: the structure is ours and its length set as the call asks.
    (unsafe { GetWindowPlacement(h(hwnd), &mut p) } != 0).then_some(p)
}
/// Puts `to` where `from` stands, `show` as how it then shows.
fn place_like(to: isize, from: &WINDOWPLACEMENT, show: i32) {
    let mut p = *from;
    p.showCmd = quiet(show) as u32;
    // SAFETY: a placement read from another window of ours, for ours.
    unsafe { SetWindowPlacement(h(to), &p) };
}
/// In the background test mode nothing it shows takes the front.
fn quiet(show: i32) -> i32 {
    if gpui_windows::background() && show != SW_HIDE { SW_SHOWNOACTIVATE } else { show }
}
fn changed() {
    crate::native::defer(|cx| cx.refresh_windows());
}

/// The windows of `hwnd`'s group in tab order (itself alone when it has
/// none).
pub fn group_of(hwnd: isize) -> Vec<isize> {
    GROUPS.with(|g| {
        g.borrow()
            .iter()
            .find(|group| group.contains(&hwnd))
            .cloned()
            .unwrap_or_else(|| vec![hwnd])
    })
}
/// The group's window that shows (`hwnd` itself when alone).
pub fn shown_of(hwnd: isize) -> isize {
    let group = group_of(hwnd);
    group.iter().copied().find(|w| visible(*w)).unwrap_or(hwnd)
}

/// `hwnd` joins `leader`'s group as its tab at `index` (at the end when
/// `None`). `select`: it shows, in the leader's frame; else it waits hidden.
pub fn join(leader: isize, hwnd: isize, index: Option<usize>, select: bool) {
    if leader == hwnd {
        return;
    }
    leave(hwnd, false);
    GROUPS.with(|g| {
        let mut g = g.borrow_mut();
        let at = match g.iter().position(|group| group.contains(&leader)) {
            Some(at) => at,
            None => {
                g.push(vec![leader]);
                g.len() - 1
            }
        };
        let group = &mut g[at];
        let index = index.unwrap_or(group.len()).min(group.len());
        group.insert(index, hwnd);
    });
    let shown = shown_of(leader);
    if select {
        self::select(hwnd);
    } else if shown != hwnd {
        if let Some(p) = placement(shown) {
            place_like(hwnd, &p, SW_HIDE);
        }
        // SAFETY: hides a window of ours.
        unsafe { ShowWindow(h(hwnd), SW_HIDE) };
    }
    changed();
}

/// Brings `hwnd`'s tab forward: it takes the shown tab's frame and the
/// keyboard, and the tab that showed hides.
pub fn select(hwnd: isize) {
    let shown = group_of(hwnd).into_iter().find(|w| *w != hwnd && visible(*w));
    let Some(shown) = shown else {
        // SAFETY: shows a window of ours.
        unsafe { ShowWindow(h(hwnd), SW_SHOWNA) };
        activate(hwnd);
        return;
    };
    if let Some(p) = placement(shown) {
        let show = if p.showCmd == SW_SHOWMAXIMIZED as u32 { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL };
        place_like(hwnd, &p, show);
    } else {
        // SAFETY: shows a window of ours.
        unsafe { ShowWindow(h(hwnd), SW_SHOWNA) };
    }
    activate(hwnd);
    // SAFETY: hides a window of ours.
    unsafe { ShowWindow(h(shown), SW_HIDE) };
    changed();
}
fn activate(hwnd: isize) {
    if !gpui_windows::background() {
        // SAFETY: a window of this process, after its own user input.
        unsafe { SetForegroundWindow(h(hwnd)) };
    }
}

/// The tab `by` places along from `hwnd`'s, wrapping (Show Next Tab).
pub fn step(hwnd: isize, by: isize) {
    let group = group_of(hwnd);
    if group.len() < 2 {
        return;
    }
    let at = group.iter().position(|w| *w == shown_of(hwnd)).unwrap_or(0) as isize;
    let n = group.len() as isize;
    select(group[(at + by).rem_euclid(n) as usize]);
}

/// Moves `hwnd`'s tab to `index` in its group.
pub fn move_to(hwnd: isize, index: usize) {
    GROUPS.with(|g| {
        if let Some(group) = g.borrow_mut().iter_mut().find(|group| group.contains(&hwnd)) {
            group.retain(|w| *w != hwnd);
            group.insert(index.min(group.len()), hwnd);
        }
    });
    changed();
}
/// Moves `hwnd`'s tab `by` places along (Move Tab Left / Right).
pub fn move_by(hwnd: isize, by: isize) {
    let group = group_of(hwnd);
    if let Some(at) = group.iter().position(|w| *w == hwnd) {
        move_to(hwnd, (at as isize + by).clamp(0, group.len() as isize - 1) as usize);
    }
}

/// `hwnd` leaves its group. When it was the tab that showed, its neighbour
/// (the next tab, else the one before) shows in its place; `show_self`:
/// it stays on screen as a window of its own.
pub fn leave(hwnd: isize, show_self: bool) {
    let group = group_of(hwnd);
    if group.len() < 2 {
        return;
    }
    GROUPS.with(|g| {
        let mut g = g.borrow_mut();
        for group in g.iter_mut() {
            group.retain(|w| *w != hwnd);
        }
        g.retain(|group| group.len() > 1);
    });
    let at = group.iter().position(|w| *w == hwnd).unwrap_or(0);
    let rest: Vec<isize> = group.into_iter().filter(|w| *w != hwnd).collect();
    // None of the others shows (this one did, or was closed showing): its
    // neighbour takes its place.
    if !rest.iter().any(|w| visible(*w))
        && let Some(&next) = rest.get(at).or(rest.last())
    {
        // SAFETY: a plain query on our own window.
        let live = unsafe { IsWindow(h(hwnd)) } != 0;
        match placement(hwnd).filter(|_| live) {
            Some(p) => place_like(next, &p, SW_SHOWNOACTIVATE),
            // SAFETY: shows a window of ours.
            None => unsafe {
                ShowWindow(h(next), SW_SHOWNOACTIVATE);
            },
        }
    }
    if show_self && !visible(hwnd) {
        // SAFETY: shows a window of ours.
        unsafe { ShowWindow(h(hwnd), quiet(SW_SHOWNORMAL)) };
    }
    changed();
}

/// Move Tab to New Window, or a tab torn off the strip: `hwnd` leaves its
/// group and shows on its own, its title bar under `at` (screen pixels)
/// when given.
pub fn detach(hwnd: isize, at: Option<POINT>) {
    if group_of(hwnd).len() < 2 {
        return;
    }
    let from = placement(shown_of(hwnd));
    leave(hwnd, false);
    if let Some(mut p) = from {
        let (w, hgt) = (
            p.rcNormalPosition.right - p.rcNormalPosition.left,
            p.rcNormalPosition.bottom - p.rcNormalPosition.top,
        );
        let (x, y) = match at {
            Some(at) => (at.x - 80, at.y - 12),
            None => (p.rcNormalPosition.left + 32, p.rcNormalPosition.top + 32),
        };
        p.rcNormalPosition.left = x;
        p.rcNormalPosition.top = y;
        p.rcNormalPosition.right = x + w;
        p.rcNormalPosition.bottom = y + hgt;
        place_like(hwnd, &p, SW_SHOWNORMAL);
    } else {
        // SAFETY: shows a window of ours.
        unsafe { ShowWindow(h(hwnd), quiet(SW_SHOWNORMAL)) };
    }
    activate(hwnd);
    changed();
}

/// Merge All Windows: every window in `windows` joins `into`'s group, in
/// their order, hidden behind the tab that shows.
pub fn merge(into: isize, windows: &[isize]) {
    for &w in windows {
        if w != into && !group_of(into).contains(&w) {
            join(into, w, None, false);
        }
    }
}

/// The shown tab moved or resized: the hidden ones take its frame, so a tab
/// brought forward or left showing when this one closes stands in place.
pub fn follow(hwnd: isize) {
    let group = group_of(hwnd);
    if group.len() < 2 || !visible(hwnd) {
        return;
    }
    let Some(p) = placement(hwnd) else {
        return;
    };
    for w in group.into_iter().filter(|w| *w != hwnd) {
        if let Some(mut q) = placement(w) {
            q.rcNormalPosition = p.rcNormalPosition;
            q.showCmd = SW_HIDE as _;
            // SAFETY: a hidden window of ours keeps hidden.
            unsafe { SetWindowPlacement(h(w), &q) };
        }
    }
}
