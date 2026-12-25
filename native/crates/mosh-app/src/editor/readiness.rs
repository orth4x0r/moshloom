//! Is the show all right? One plain answer each for Autopilot, the sound and the projector.
//!
//! The performer plays the set and nobody operates the visuals, so the window has to say at a
//! glance whether anything needs them, and offer the one thing to do about it. This is a pure
//! function of what the window already knows: the show view, the start strip and the `Start show`
//! button all read the same three answers.

use mosh_core::ShowMode;

use crate::core::{SourceKind, Status};
use crate::editor::ui::StageInfo;
use crate::monitor::{MasterMix, OutputMode};
use crate::settings::TapPluginStatus;

/// Master opacity under which the stage counts as dark.
const DARK: f32 = 0.05;

/// How much something needs the performer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Good,
    /// The show goes on, but not as planned.
    Attention,
    /// The audience sees nothing, or the visuals do not follow the set.
    Problem,
}

/// The one thing that puts a check right. All of them only move the show towards running, which
/// is why the show view offers them even while the controls are locked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    TurnOnAutopilot,
    ResumeAutopilot,
    /// Put the stage on the projector, or have it wait for one to be plugged in.
    OpenProjector,
    LightsOn,
    Unfreeze,
    MasterUp,
    TestCardOff,
    InstallPlugin,
}

impl Fix {
    /// The button's words.
    pub fn label(self) -> &'static str {
        match self {
            Fix::TurnOnAutopilot => "Turn on Autopilot",
            Fix::ResumeAutopilot => "Resume",
            Fix::OpenProjector => "Open projector",
            Fix::LightsOn => "End blackout",
            Fix::Unfreeze => "Unfreeze",
            Fix::MasterUp => "Master to 100%",
            Fix::TestCardOff => "Back to the show",
            Fix::InstallPlugin => "Install plugin",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    pub level: Level,
    /// A few words, readable from a step back.
    pub title: String,
    /// One sentence: what is going on, or what to do about it.
    pub detail: String,
    pub fix: Option<Fix>,
}

impl Check {
    fn new(
        name: &'static str,
        level: Level,
        title: impl Into<String>,
        detail: impl Into<String>,
        fix: Option<Fix>,
    ) -> Check {
        Check {
            name,
            level,
            title: title.into(),
            detail: detail.into(),
            fix,
        }
    }
}

/// What the answers are made from.
pub struct Inputs<'a> {
    pub mode: ShowMode,
    pub has_clips: bool,
    pub status: &'a Status,
    pub stage: &'a StageInfo,
    pub master: &'a MasterMix,
    pub tap: &'a TapPluginStatus,
    /// The source is a microphone or line input.
    pub line_in: bool,
    /// Live has been playing with no sound arriving for a while.
    pub quiet: bool,
}

/// Autopilot, sound and projector, in that order.
pub fn checks(input: &Inputs) -> [Check; 3] {
    [autopilot(input), sound(input), projector(input)]
}

/// The worst of them.
pub fn overall(checks: &[Check]) -> Level {
    checks.iter().map(|check| check.level).max().unwrap_or(Level::Good)
}

fn autopilot(input: &Inputs) -> Check {
    let check = |level, title: &str, detail: &str, fix| {
        Check::new("AUTOPILOT", level, title, detail, fix)
    };
    if input.stage.stalled {
        return check(
            Level::Problem,
            "Visuals stopped",
            "The picture has not changed for a few seconds. If it does not come back, close and open ilanaVisual.",
            None,
        );
    }
    if !input.has_clips {
        return check(
            Level::Problem,
            "No visuals",
            "This show has no clips. Open a show, or drag visuals from the browser.",
            None,
        );
    }
    match input.mode {
        _ if input.status.locked => check(
            Level::Attention,
            "Paused",
            "The visuals stay on the current scene until you resume.",
            Some(Fix::ResumeAutopilot),
        ),
        ShowMode::Autopilot if input.status.resting => check(
            Level::Good,
            "Waiting for sound",
            "Shows a calm scene until the music plays.",
            None,
        ),
        ShowMode::Autopilot => check(
            Level::Good,
            "On",
            "Changes scenes by itself, following the music.",
            None,
        ),
        ShowMode::Arrangement if input.status.source.0 == SourceKind::Plugin => check(
            Level::Good,
            "Following Live",
            "Plays the Arrangement along with Live's playhead.",
            None,
        ),
        ShowMode::Arrangement => check(
            Level::Attention,
            "Following a timeline",
            "Plays the Arrangement, but Live is not connected to move the playhead.",
            Some(Fix::TurnOnAutopilot),
        ),
        ShowMode::Session => check(
            Level::Problem,
            "Off",
            "Scenes only change when somebody launches them.",
            Some(Fix::TurnOnAutopilot),
        ),
    }
}

fn sound(input: &Inputs) -> Check {
    let check = |level, title: &str, detail: &str, fix| Check::new("AUDIO", level, title, detail, fix);
    let installed = input.tap.installed_path.is_some();
    // Offered only where there is a plugin to copy.
    let install =
        (!installed && input.tap.source_dll.is_some()).then_some(Fix::InstallPlugin);
    match input.status.source.0 {
        SourceKind::Plugin if input.quiet => check(
            Level::Attention,
            "Live is silent",
            "Live is playing but no sound arrives. Check that ilanaVisual Tap is on the Master track.",
            None,
        ),
        SourceKind::Plugin if input.status.transport => check(
            Level::Good,
            "Ableton Live",
            "Hears the Master track and follows Live's tempo.",
            None,
        ),
        SourceKind::Plugin => check(
            Level::Good,
            "Ableton Live",
            "Connected. Live is stopped: press play there.",
            None,
        ),
        SourceKind::Song => check(
            Level::Good,
            "Song player",
            "Follows the song playing in ilanaVisual.",
            None,
        ),
        SourceKind::Loopback if input.line_in => check(
            Level::Good,
            "Line input",
            "Follows the sound of the chosen input.",
            None,
        ),
        SourceKind::Loopback => check(
            Level::Attention,
            "Computer sound",
            if installed {
                "Not connected to Live. Put ilanaVisual Tap on Live's Master track."
            } else {
                "Not connected to Live. Install the plugin, then put it on Live's Master track."
            },
            install,
        ),
        SourceKind::Silent => check(
            Level::Problem,
            "No sound",
            if installed {
                "Put ilanaVisual Tap on Live's Master track, or play a song."
            } else {
                "Install the plugin and put it on Live's Master track, or play a song."
            },
            install,
        ),
    }
}

fn projector(input: &Inputs) -> Check {
    let check = |level, title: String, detail: String, fix| {
        Check::new("PROJECTOR", level, title, detail, fix)
    };
    let external = input.stage.displays.iter().any(|display| !display.primary);
    let open = matches!(
        input.stage.output_mode,
        OutputMode::Fullscreen { .. } | OutputMode::Windowed { .. }
    );
    // What makes an open stage dark or still comes before where the stage is.
    if open {
        let (title, detail, level, fix) = if input.master.blackout {
            ("Black", "Blackout is on.", Level::Problem, Fix::LightsOn)
        } else if input.master.opacity <= DARK {
            ("Black", "The master fader is down.", Level::Problem, Fix::MasterUp)
        } else if input.master.test_card {
            ("Test card", "The projector shows the test card.", Level::Attention, Fix::TestCardOff)
        } else if input.master.hold {
            ("Frozen", "The projector holds one picture.", Level::Attention, Fix::Unfreeze)
        } else {
            return open_stage(input, external);
        };
        return check(level, title.to_string(), detail.to_string(), Some(fix));
    }
    match input.stage.output_mode {
        OutputMode::Waiting { .. } => check(
            Level::Problem,
            "Not connected".to_string(),
            "Plug it in and the picture appears by itself. Already plugged in? Press Windows+P and choose Extend.".to_string(),
            None,
        ),
        _ if external => check(
            Level::Problem,
            "Off".to_string(),
            "A second display is connected and shows nothing yet.".to_string(),
            Some(Fix::OpenProjector),
        ),
        _ => check(
            Level::Problem,
            "Not connected".to_string(),
            "Plug it in. Already plugged in? Press Windows+P and choose Extend.".to_string(),
            None,
        ),
    }
}

/// A stage that is open, lit and moving: is it where the audience looks?
fn open_stage(input: &Inputs, external: bool) -> Check {
    let fix = external.then_some(Fix::OpenProjector);
    let (level, title, detail, fix) = match input.stage.output_mode {
        OutputMode::Fullscreen { monitor_index } => {
            let display = input
                .stage
                .displays
                .iter()
                .find(|display| display.index == monitor_index);
            let size = display.map_or(String::new(), |d| format!(", {} × {}", d.width, d.height));
            if display.is_some_and(|display| display.primary) {
                (
                    Level::Attention,
                    "On this screen".to_string(),
                    "The stage covers the computer's own screen.".to_string(),
                    fix,
                )
            } else {
                (
                    Level::Good,
                    "On".to_string(),
                    format!("Full screen on display {}{size}.", monitor_index + 1),
                    None,
                )
            }
        }
        _ => (
            Level::Attention,
            "In a window".to_string(),
            "The stage is a window on the desktop, not full screen.".to_string(),
            fix,
        ),
    };
    Check::new("PROJECTOR", level, title, detail, fix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::SourceName;
    use crate::editor::ui::StageDisplay;

    fn display(index: u32, primary: bool) -> StageDisplay {
        StageDisplay {
            index,
            name: format!("DISPLAY{index}"),
            width: 1920,
            height: 1080,
            primary,
        }
    }

    struct Rig {
        mode: ShowMode,
        status: Status,
        stage: StageInfo,
        master: MasterMix,
        tap: TapPluginStatus,
        quiet: bool,
    }

    /// A show as it should be: Autopilot, Live playing, full screen on the second display.
    fn rig() -> Rig {
        Rig {
            mode: ShowMode::Autopilot,
            status: Status {
                source: SourceName(SourceKind::Plugin),
                transport: true,
                ..Status::default()
            },
            stage: StageInfo {
                output_mode: OutputMode::Fullscreen { monitor_index: 1 },
                displays: vec![display(0, true), display(1, false)],
                ..StageInfo::default()
            },
            master: MasterMix::default(),
            tap: TapPluginStatus {
                installed_path: Some("tap.vst3".into()),
                source_dll: Some("mosh_tap.dll".into()),
            },
            quiet: false,
        }
    }

    fn run(rig: &Rig) -> [Check; 3] {
        checks(&Inputs {
            mode: rig.mode,
            has_clips: true,
            status: &rig.status,
            stage: &rig.stage,
            master: &rig.master,
            tap: &rig.tap,
            line_in: false,
            quiet: rig.quiet,
        })
    }

    #[test]
    fn a_running_show_is_all_good_and_asks_for_nothing() {
        let all = run(&rig());
        assert_eq!(overall(&all), Level::Good, "{all:?}");
        assert!(all.iter().all(|check| check.fix.is_none()));
    }

    #[test]
    fn autopilot_off_paused_or_stalled_is_said() {
        let mut show = rig();
        show.mode = ShowMode::Session;
        let [autopilot, ..] = run(&show);
        assert_eq!(
            (autopilot.level, autopilot.fix),
            (Level::Problem, Some(Fix::TurnOnAutopilot))
        );

        let mut show = rig();
        show.status.locked = true;
        let [autopilot, ..] = run(&show);
        assert_eq!(
            (autopilot.level, autopilot.fix),
            (Level::Attention, Some(Fix::ResumeAutopilot))
        );

        let mut show = rig();
        show.stage.stalled = true;
        assert_eq!(run(&show)[0].level, Level::Problem);

        // Silence between songs is part of a set, not a fault.
        let mut show = rig();
        show.status.resting = true;
        let [autopilot, ..] = run(&show);
        assert_eq!((autopilot.level, &*autopilot.title), (Level::Good, "Waiting for sound"));

        // The Arrangement is a plan of its own, as long as Live moves it.
        let mut show = rig();
        show.mode = ShowMode::Arrangement;
        assert_eq!(run(&show)[0].level, Level::Good);
        show.status.source = SourceName(SourceKind::Loopback);
        assert_eq!(run(&show)[0].level, Level::Attention);
    }

    #[test]
    fn the_sound_says_whether_live_is_heard() {
        let mut show = rig();
        show.status.transport = false;
        assert_eq!(run(&show)[1].level, Level::Good, "stopped between songs is no fault");
        show.quiet = true;
        assert_eq!(run(&show)[1].level, Level::Attention);

        let mut show = rig();
        show.status.source = SourceName(SourceKind::Loopback);
        assert_eq!((run(&show)[1].level, run(&show)[1].fix), (Level::Attention, None));
        show.tap.installed_path = None;
        assert_eq!(run(&show)[1].fix, Some(Fix::InstallPlugin));
        show.status.source = SourceName(SourceKind::Silent);
        assert_eq!(run(&show)[1].level, Level::Problem);
    }

    #[test]
    fn a_dark_projector_is_never_called_good() {
        for (master, fix) in [
            (MasterMix { blackout: true, ..Default::default() }, Fix::LightsOn),
            (MasterMix { opacity: 0.0, ..Default::default() }, Fix::MasterUp),
            (MasterMix { hold: true, ..Default::default() }, Fix::Unfreeze),
            (MasterMix { test_card: true, ..Default::default() }, Fix::TestCardOff),
        ] {
            let mut show = rig();
            show.master = master;
            let [_, _, projector] = run(&show);
            assert!(projector.level > Level::Good, "{projector:?}");
            assert_eq!(projector.fix, Some(fix));
        }
    }

    #[test]
    fn the_projector_offers_what_is_possible() {
        let mut show = rig();
        show.stage.output_mode = OutputMode::Off;
        assert_eq!(run(&show)[2].fix, Some(Fix::OpenProjector));
        // With only the laptop's screen there is nothing to open.
        show.stage.displays.truncate(1);
        let [_, _, projector] = run(&show);
        assert_eq!((projector.level, projector.fix), (Level::Problem, None));

        let mut show = rig();
        show.stage.output_mode = OutputMode::Waiting { monitor_index: 1 };
        assert_eq!(run(&show)[2].level, Level::Problem);
        show.stage.output_mode = OutputMode::Fullscreen { monitor_index: 0 };
        assert_eq!(
            (run(&show)[2].level, run(&show)[2].fix),
            (Level::Attention, Some(Fix::OpenProjector))
        );
    }
}
