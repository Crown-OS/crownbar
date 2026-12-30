//! The bar's frame clock.
//!
//! Every spring on the bar — a pill's glyph morphing, the panel thrown out of
//! its pill — is stepped here, once per display frame, and only while one of
//! them is moving. At rest the bar requests no frames at all.
//!
//! The springs are solved in closed form, so each step is the whole time since
//! the last frame. The first callback after rest sets the start time on the
//! same clock that will provide the later samples.

use std::time::Duration;

use crownui::prelude::{Cx, Styled, View, component, keyed};

use crate::{pill::nothing, popup, state::Bar};
use crownbar_widgets::{WidgetMask, animation::FrameStep};

/// Starts the springs of the widgets in `widgets` and keeps frames coming
/// until they and the panel come to rest. With no widgets and no panel up
/// there is nothing to step, so no frame is asked for.
pub fn animate(cx: &mut Cx, bar: Bar, widgets: WidgetMask) {
    if widgets == 0 && !bar.popup.present.with_untracked(cx, |present| *present) {
        return;
    }
    let schedule = bar.clock.update(cx, |clock| {
        clock.active |= widgets;
        !std::mem::replace(&mut clock.scheduled, true)
    });
    if schedule {
        // A frame asked for from a view's scope is dropped with the view,
        // which would leave the clock waiting for it forever.
        let root = cx.root_scope();
        let asking = cx.set_current_scope(root);
        cx.request_animation_frame(move |cx, now| frame(cx, bar, now));
        cx.set_current_scope(asking);
    }
}

/// An invisible view that is built again when the user turns motion off or on.
/// Its build steps every widget once: a sweep that stood still starts again.
pub fn motion_wakeup(bar: Bar) -> impl View {
    component(move |cx| {
        let policy = cx.motion_policy();
        keyed(
            move |runtime| policy.get(runtime).allows_motion(),
            move |cx, _| {
                animate(cx, bar, WidgetMask::MAX);
                nothing()
            },
        )
        .display_none()
    })
}

fn frame(cx: &mut Cx, bar: Bar, now: Duration) {
    let (active, elapsed) = bar.clock.update(cx, |clock| {
        clock.scheduled = false;
        let elapsed = now.saturating_sub(clock.last.replace(now).unwrap_or(now));
        (std::mem::take(&mut clock.active), elapsed.as_secs_f32())
    });
    let step = FrameStep::new(elapsed, cx.motion_policy().get(cx));
    let moving = if active == 0 {
        0
    } else {
        let moving = bar
            .state
            .update(cx, |state| state.widgets.step_animations(active, step));
        bar.touch(cx, active);
        moving
    };
    let panel_moving = popup::step(cx, bar, step);
    if moving != 0 || panel_moving {
        animate(cx, bar, moving);
    } else {
        bar.clock.update(cx, |clock| {
            if !clock.scheduled {
                clock.last = None;
            }
        });
    }
}
