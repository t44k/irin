//! Swipes that move the workspaces sideways and the boards up and down under the fingers (a
//! touchpad's or a touchscreen's): the slide follows them, stays put while they rest, and when
//! they lift goes on to the next workspace or board if it got past halfway, counting the speed
//! they had, or back otherwise.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use smithay::output::Output;

use super::{WorkspaceId, WorkspaceKind};
use crate::config::action::{Direction, StageCmd, WorkspaceTarget};
use crate::config::{Action, Config};
use crate::layout::set::SetId;
use crate::state::Oppas;

/// Touchpad travel (libinput's units) for a whole workspace or board.
pub const TOUCHPAD_DISTANCE: f64 = 300.0;
/// How far ahead the speed at the end carries a swipe, in seconds of it.
const MOMENTUM: f64 = 0.2;
/// The speed is taken over this much of the end.
const SPEED_WINDOW: Duration = Duration::from_millis(100);
/// How far a swipe gives way where there's nothing to go to.
const GIVE: f64 = 0.08;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeAxis {
    /// Sideways: the workspaces.
    Workspaces,
    /// Up and down: the boards.
    Boards,
}

/// The swipe under the fingers.
pub struct Swipe {
    output: Output,
    axis: SwipeAxis,
    /// +1 when fingers going left (or up) bring the next one, as the content follows them; -1
    /// the other way.
    sign: f64,
    /// Finger travel for a whole workspace or board.
    distance: f64,
    /// Finger travel so far along the axis (right or down positive).
    offset: f64,
    samples: VecDeque<(Instant, f64)>,
    /// Where it started: the workspace, and for boards the board up then.
    workspace: WorkspaceId,
    board: SetId,
}

impl Swipe {
    /// How far towards the next one (negative: the previous one), in workspaces or boards.
    fn travel(&self) -> f64 {
        -self.offset * self.sign / self.distance
    }

    /// The travel's speed over the end, in workspaces or boards a second (none when the fingers
    /// rested before lifting).
    fn speed(&self, now: Instant) -> f64 {
        let mut recent = self.samples.iter().filter(|(t, _)| now.duration_since(*t) <= SPEED_WINDOW);
        let (Some(first), Some(last)) = (recent.next(), recent.next_back()) else { return 0.0 };
        let dt = now.duration_since(first.0).as_secs_f64().max(last.0.duration_since(first.0).as_secs_f64());
        if dt <= 0.0 {
            return 0.0;
        }
        -(last.1 - first.1) / dt * self.sign / self.distance
    }
}

/// Whether swipes of `fingers` fingers along an axis move the workspaces or the boards under
/// the fingers (both ways of it run `workspace` / `board` next and prev), and which way round.
pub fn swipe_axis(config: &Config, fingers: u32, sideways: bool) -> Option<(SwipeAxis, f64)> {
    let action = |direction| config.compiled.gestures.iter().find(|g| g.fingers == fingers && g.direction == direction).map(|g| &g.action);
    let (towards, away) = if sideways { (Direction::Left, Direction::Right) } else { (Direction::Up, Direction::Down) };
    let (a, b) = (action(towards)?, action(away)?);
    use Action::{Stage, Workspace};
    match (a, b) {
        (Workspace(WorkspaceTarget::Next), Workspace(WorkspaceTarget::Prev)) => Some((SwipeAxis::Workspaces, 1.0)),
        (Workspace(WorkspaceTarget::Prev), Workspace(WorkspaceTarget::Next)) => Some((SwipeAxis::Workspaces, -1.0)),
        (Stage(StageCmd::CycleNext), Stage(StageCmd::CyclePrev)) => Some((SwipeAxis::Boards, 1.0)),
        (Stage(StageCmd::CyclePrev), Stage(StageCmd::CycleNext)) => Some((SwipeAxis::Boards, -1.0)),
        _ => None,
    }
}

/// Whether a swipe let go at `travel` with `speed` goes on (rather than back): past halfway,
/// counting where its speed would carry it.
pub fn goes_on(travel: f64, speed: f64) -> bool {
    let direction = if travel >= 0.0 { 1.0 } else { -1.0 };
    (travel + speed * MOMENTUM) * direction >= 0.5
}

/// How far a swipe that can't go anywhere gives way, for `travel`.
fn give(travel: f64) -> f64 {
    GIVE * (1.0 - (-travel.abs() * 3.0).exp())
}

impl Oppas {
    /// Starts moving `output`'s workspaces or boards with the fingers. False when there's
    /// nothing to move (no workspace there, a swipe already going).
    pub fn swipe_begin(&mut self, output: Output, axis: SwipeAxis, sign: f64, distance: f64) -> bool {
        if self.swipe.is_some() || self.is_locked() || distance <= 0.0 {
            return false;
        }
        let Some(os) = self.output_state(&output) else { return false };
        let workspace = match axis {
            SwipeAxis::Workspaces => os.workspace,
            SwipeAxis::Boards => os.special.unwrap_or(os.workspace),
        };
        let board = self.workspace(workspace).map_or(SetId(0), |w| w.set().id);
        self.swipe = Some(Swipe { output, axis, sign, distance, offset: 0.0, samples: VecDeque::new(), workspace, board });
        true
    }

    /// The fingers moved `delta` along the swipe's axis (right or down positive).
    pub fn swipe_update(&mut self, delta: f64) {
        let Some(swipe) = &mut self.swipe else { return };
        swipe.offset += delta;
        let now = Instant::now();
        swipe.samples.push_back((now, swipe.offset));
        while swipe.samples.front().is_some_and(|(t, _)| now.duration_since(*t) > SPEED_WINDOW) {
            swipe.samples.pop_front();
        }
        let travel = swipe.travel();
        let (output, axis, ws, board) = (swipe.output.clone(), swipe.axis, swipe.workspace, swipe.board);
        let direction = if travel >= 0.0 { 1 } else { -1 };
        match axis {
            SwipeAxis::Workspaces => {
                let (reachable, to) = self.swipe_workspace(ws, direction);
                let progress = if reachable { travel.abs().min(1.0) } else { give(travel) };
                self.animations.workspace_held(&output, ws, to.filter(|_| reachable), direction, progress);
            }
            SwipeAxis::Boards => {
                let Some((from, to)) = self.swipe_boards(ws, board, direction) else { return };
                let progress = if to.is_some() { travel.abs().min(1.0) } else { give(travel) };
                self.animations.board_held(&output, ws, from, to, direction, progress);
            }
        }
        self.queue_redraw(&output);
    }

    /// The fingers lifted (or the swipe was called off): on to the next one, or back.
    pub fn swipe_end(&mut self, cancelled: bool) {
        let Some(swipe) = self.swipe.take() else { return };
        let travel = swipe.travel();
        let direction = if travel >= 0.0 { 1 } else { -1 };
        let speed = swipe.speed(Instant::now());
        let on = !cancelled && goes_on(travel, speed);
        tracing::debug!(?swipe.axis, travel, speed, cancelled, on, "swipe let go");
        let output = swipe.output.clone();
        match swipe.axis {
            SwipeAxis::Workspaces => {
                let from = swipe.workspace;
                let (reachable, to) = self.swipe_workspace(from, direction);
                if !reachable {
                    self.animations.workspace_settle(&output, from, None, direction, give(travel), 0.0);
                } else if on {
                    let index = self.regular_index(from) as i64 + i64::from(direction);
                    let to = self.regular_workspace(index.max(1) as u32);
                    self.switch_to_workspace(to);
                    // Not from the start: from where the fingers left it.
                    self.animations.workspace_settle(&output, from, Some(to), direction, travel.abs().min(1.0), 1.0);
                } else {
                    self.animations.workspace_settle(&output, from, to, direction, travel.abs().min(1.0), 0.0);
                }
            }
            SwipeAxis::Boards => {
                let ws = swipe.workspace;
                let Some((from, to)) = self.swipe_boards(ws, swipe.board, direction) else { return };
                let Some(to) = to else {
                    self.animations.board_settle(&output, ws, from, None, direction, give(travel), 0.0);
                    self.queue_redraw(&output);
                    return;
                };
                let position = super::boards::rail_position_of(&self.rail_entries(ws), Some(to));
                if on && let Some(position) = position {
                    // A pinned board comes over from where it lives.
                    if self.raise_rail_entry(ws, position) {
                        self.after_set_change(ws);
                    }
                    // The swipe already shows the boards' windows where they go, not morphing
                    // between the canvas and the rail.
                    let windows: Vec<_> = [from, to]
                        .into_iter()
                        .filter_map(|id| self.find_set(id))
                        .flat_map(|(_, s)| s.windows().collect::<Vec<_>>())
                        .collect();
                    self.animations.forget_moves(windows);
                    self.animations.board_settle(&output, ws, from, Some(to), direction, travel.abs().min(1.0), 1.0);
                } else {
                    self.animations.board_settle(&output, ws, from, Some(to), direction, travel.abs().min(1.0), 0.0);
                }
            }
        }
        self.queue_redraw(&output);
    }

    /// A regular workspace's number (1 for anything else).
    fn regular_index(&self, ws: WorkspaceId) -> u32 {
        match self.workspace(ws).map(|w| &w.kind) {
            Some(WorkspaceKind::Regular(i)) => *i,
            _ => 1,
        }
    }

    /// Whether a swipe from `from` can go `direction` (there's no workspace before the first, and
    /// one shown on another screen stays there), and the workspace there if it exists yet.
    fn swipe_workspace(&self, from: WorkspaceId, direction: i32) -> (bool, Option<WorkspaceId>) {
        let index = self.regular_index(from) as i64 + i64::from(direction);
        if index < 1 {
            return (false, None);
        }
        let to = self.workspaces.iter().find(|w| w.kind == WorkspaceKind::Regular(index as u32)).map(|w| w.id);
        match to {
            Some(to) if self.is_visible(to) => (false, None),
            to => (true, to),
        }
    }

    /// The board a swipe started on, and the one `direction` from it (as `board next|prev`,
    /// around the rail, pinned boards included), if there's another.
    fn swipe_boards(&self, ws: WorkspaceId, board: SetId, direction: i32) -> Option<(SetId, Option<SetId>)> {
        let entries = self.rail_entries(ws);
        let at = match super::boards::rail_position_of(&entries, Some(board)) {
            Some(at) => at,
            None => self.rail_current(ws, &entries),
        };
        let from = entries.get(at)?.set;
        let to = super::boards::rail_step(entries.len(), at, direction > 0).map(|i| entries[i].set);
        Some((from, to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letting_go_goes_on_past_halfway_or_with_speed() {
        assert!(goes_on(0.6, 0.0));
        assert!(!goes_on(0.4, 0.0));
        // A flick carries a short swipe on; going back fast takes it back.
        assert!(goes_on(0.2, 2.0));
        assert!(!goes_on(0.7, -2.0));
        // The other way just the same.
        assert!(goes_on(-0.6, 0.0));
        assert!(goes_on(-0.2, -2.0));
        assert!(!goes_on(-0.2, 0.0));
    }

    #[test]
    fn swipes_follow_the_built_in_gestures() {
        let config = Config::parse("", None).unwrap();
        assert_eq!(swipe_axis(&config, 3, true), Some((SwipeAxis::Workspaces, 1.0)));
        assert_eq!(swipe_axis(&config, 3, false), Some((SwipeAxis::Boards, 1.0)));
        assert_eq!(swipe_axis(&config, 4, true), None);
        // Swiped the other way round, the slide goes the other way round too.
        let flipped = Config::parse(
            "[[gesture]]\nfingers = 3\ndirection = \"left\"\naction = \"workspace prev\"\n\
             [[gesture]]\nfingers = 3\ndirection = \"right\"\naction = \"workspace next\"\n",
            None,
        )
        .unwrap();
        assert_eq!(swipe_axis(&flipped, 3, true), Some((SwipeAxis::Workspaces, -1.0)));
        assert_eq!(swipe_axis(&flipped, 3, false), None);
    }

    #[test]
    fn resting_fingers_have_no_speed() {
        let now = Instant::now();
        let mut swipe = Swipe {
            output: Output::new("test".into(), smithay::output::PhysicalProperties {
                size: (0, 0).into(),
                subpixel: smithay::output::Subpixel::Unknown,
                make: String::new(),
                model: String::new(),
                serial_number: String::new(),
            }),
            axis: SwipeAxis::Workspaces,
            sign: 1.0,
            distance: 100.0,
            offset: -60.0,
            samples: VecDeque::new(),
            workspace: WorkspaceId(1),
            board: SetId(0),
        };
        swipe.samples.extend([(now - Duration::from_millis(50), -20.0), (now, -60.0)]);
        // 40 units in 50 ms, left: towards the next one.
        assert!((swipe.speed(now) - 8.0).abs() < 1e-6, "{}", swipe.speed(now));
        assert_eq!(swipe.speed(now + Duration::from_millis(300)), 0.0);
    }

    #[test]
    fn going_nowhere_gives_a_little() {
        assert_eq!(give(0.0), 0.0);
        assert!(give(0.3) > 0.0 && give(5.0) <= GIVE);
    }
}
