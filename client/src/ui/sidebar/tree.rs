//! A bounded guide mask travels with each row (including cached folded spans).
//! Bit zero means another sibling follows, bit one refers to its parent, etc.
//! The parent of a row outside the viewport never has to be laid out.
use super::*;
use gpui::{Bounds, HitboxBehavior, canvas, fill, point, size};

const TRACKS: usize = 24;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct TreeLine {
    depth: u16,
    more: u32,
}

impl TreeLine {
    pub(super) const ROOT: Self = Self { depth: 0, more: 0 };

    pub(super) fn child(self, more: bool) -> Self {
        Self {
            depth: self.depth.saturating_add(1),
            more: (self.more << 1) | u32::from(more),
        }
    }
    pub(super) fn depth(self) -> usize {
        usize::from(self.depth)
    }

    /// Unusually deep manually registered paths still identify their parent
    /// once there is no room for another distinct pixel column.
    pub(super) fn needs_parent(self) -> bool {
        self.depth() > TRACKS
    }

    pub(super) fn under(self, outer: Option<Self>) -> Self {
        let Some(outer) = outer else {
            return self;
        };
        Self {
            depth: self.depth.saturating_add(outer.depth),
            more: self.more | outer.more.checked_shl(u32::from(self.depth)).unwrap_or(0),
        }
    }

    /// The list reserves board margins and a disclosure target before
    /// allocating space to the title, branch, worktree and sync controls.
    pub(super) fn content_width(self, width: Pixels, rem: Pixels) -> Pixels {
        let indent = Indent::new(f32::from(width), f32::from(rem));
        width - px(14. + SIDEBAR_PARENT_PL + 21. + indent.at(self.depth()))
    }

    pub(super) fn wrap(self, width: Pixels, window: &Window, active: bool, leaf: bool) -> Div {
        let depth = self.depth().min(TRACKS);
        let indent = Indent::new(f32::from(width), f32::from(window.rem_size()));
        let pad = SIDEBAR_PARENT_PL + indent.at(depth);
        let row = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .pl(px(pad));
        if depth == 0 {
            return row;
        }
        let t = theme();
        let guides = canvas(
            |bounds, w, _| w.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |b, hit, w, cx| {
                let hover = hit.is_hovered(w) && !cx.has_active_drag();
                let scale = w.scale_factor();
                let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
                let top = snap(b.top());
                let bottom = snap(b.bottom());
                let mid = snap(b.center().y);
                let left = b.left() + px(SIDEBAR_PARENT_PL + 9.);
                let thin = px(1.);
                let mut mask = (self.more | 1) & ((1u32 << depth) - 1);
                while mask != 0 {
                    let k = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let x = snap(left + px(indent.at(depth - 1 - k)));
                    let end = if k == 0 && self.more & 1 == 0 {
                        mid + thin
                    } else {
                        bottom
                    };
                    let ink = if k == 0 && (active || hover) {
                        rgb(t.brand).opacity(if active { 0.8 } else { 0.6 })
                    } else {
                        rgb(t.border_strong).opacity(if k == 0 { 0.94 } else { 0.72 })
                    };
                    w.paint_quad(fill(Bounds::new(point(x, top), size(thin, end - top)), ink));
                    if k == 0 {
                        let right = snap(b.left() + px(pad + if leaf { 18. } else { 3. }));
                        if right > x + thin {
                            w.paint_quad(fill(
                                Bounds::new(point(x + thin, mid), size(right - x - thin, thin)),
                                ink,
                            ));
                        }
                    }
                }
            },
        )
        .absolute()
        .inset_0();
        row.child(guides)
    }
}

/// Keep all siblings on the same column, even while filtering and folding.
/// Scale only with the width and UI scale, never with status or text length.
#[derive(Clone, Copy)]
struct Indent {
    step: f32,
    scale: f32,
}

impl Indent {
    fn new(width: f32, rem: f32) -> Self {
        let scale = rem / 16.;
        Self {
            scale,
            step: ((width / scale - 224.) / 32. + 8.).clamp(8., 12.),
        }
    }

    fn at(self, d: usize) -> f32 {
        let d = d.min(TRACKS);
        let count = |from: usize, to: usize| d.min(to).saturating_sub(from) as f32;
        let x = count(0, 4) * self.step
            + count(4, 9) * (self.step - 2.)
            + count(9, 16) * (self.step * 0.5)
            + count(16, TRACKS) * (self.step * 0.25);
        (x * self.scale).round()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registered_depths_stay_distinct_without_taking_over_the_row() {
        for w in [216., 224., 272., 304., 336., 352., 480.] {
            for scale in [0.85, 1., 1.15, 1.3] {
                let ind = Indent::new(w * scale, 16. * scale);
                for depth in 1..=TRACKS {
                    assert!(ind.at(depth) > ind.at(depth - 1));
                }
                assert!(ind.at(16) < w * scale * 0.5);
                assert_eq!(ind.at(4096), ind.at(TRACKS));
            }
        }
    }
    #[test]
    fn deep_rows_budget_for_indentation_before_allocating_status_controls() {
        let narrow = TreeLine { depth: 8, more: 0 };
        assert!(narrow.content_width(px(352.), px(16.)) < px(240.));
        assert!(TreeLine::ROOT.child(true).content_width(px(352.), px(16.)) > px(240.));
        assert!(narrow.content_width(px(430.), px(16.)) > px(240.));
        assert_eq!(
            narrow.content_width(px(352.), px(16.)),
            TreeLine {
                depth: 8,
                more: 0xff
            }
            .content_width(px(352.), px(16.))
        );
    }

    #[test]
    fn continuation_masks_stop_at_the_last_sibling_and_join_scopes() {
        let a = TreeLine::ROOT.child(true).child(false);
        let b = TreeLine::ROOT.child(false).child(true);
        assert_eq!(b.under(Some(a)), a.child(false).child(true));
        assert_eq!(b.under(Some(a)).more, 0b1001);
        let mut deep = a;
        for _ in 0..256 {
            deep = deep.child(false);
        }
        assert_eq!(deep.under(Some(a)).more, 0);
        assert!(deep.needs_parent());
        assert!(!a.needs_parent());
    }
}
