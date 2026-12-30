//! `:audio_devices` (`:ad`) and `:audio_device`: the sound card the
//! player plays through.
//!
//! The choice is the `audio_device` setting, so it is saved with the
//! others and survives a restart. A device is kept by its name, which
//! the user can read in `settings.txt` and which means the same on every
//! platform; a name no device has (the card was unplugged) plays through
//! the system's default until it is back.

use crate::cmd::ArgError;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::editor::{Editor, Overlay};

/// The row and the argument that stand for the system's default device.
const DEFAULT: &str = "default";

/// The setting the choice is kept in.
const SETTING: &str = "audio_device";

/// `:audio_devices`: the output devices, the current one marked; enter
/// plays through the selected one.
#[derive(Default)]
pub(super) struct AudioDevices;

command!(
    AudioDevices,
    AsEdit,
    "audio_devices",
    "list audio output devices, playing through the selected one on enter",
    aliases(&["ad"])
);

no_args!(AudioDevices);

impl Edit for AudioDevices {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        let mut names = editor.services.media.audio_devices();
        let current = current(editor).to_owned();
        if current != DEFAULT && !names.contains(&current) {
            // the saved one is unplugged: still shown, so it can be seen
            names.push(current.clone());
        }
        let rows = std::iter::once(DEFAULT.to_owned())
            .chain(names)
            .map(|name| format!("{} {name}", mark(&name, &current)))
            .collect();
        let overlay = Overlay::new("Audio devices".to_owned(), rows).on_enter_row("audio_device");
        editor.enter_overlay_mode(overlay);
        Ok(())
    }
}

/// `:audio_device [NAME|default]`: shows or changes the output device
/// (what `:audio_devices` runs on enter).
#[derive(Default)]
pub(super) struct AudioDevice;

command!(
    AudioDevice,
    AsEdit,
    "audio_device",
    "show or change the audio output device"
);

impl ParseArgs for AudioDevice {
    type Args<'a> = Option<String>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<String>, ArgError> {
        // a name has spaces, so its words are joined back
        Ok((!argv.is_empty()).then(|| argv.iter().collect::<Vec<_>>().join(" ")))
    }
}

impl Edit for AudioDevice {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, name: Option<String>) -> CommandResult {
        let editor = cx.editor_mut();
        let Some(name) = name else {
            let shown = format!("Audio device: {}", current(editor));
            editor.flash(shown);
            return Ok(());
        };
        let value = if name == DEFAULT { "" } else { name.as_str() };
        editor
            .settings
            .set_by_name(SETTING, value)
            .map_err(|error| CommandError::Failed(error.to_string()))?;
        if let Some(overlay) = editor
            .modal
            .overlay
            .as_mut()
            .filter(|overlay| overlay.enter == Some("audio_device"))
        {
            // the `*` follows the choice in an open `:audio_devices` popup
            for row in &mut overlay.rows {
                let marked = mark(&row[2..], &name);
                row.replace_range(..1, marked);
            }
        }
        editor.flash(format!("Audio device: {name}"));
        Ok(())
    }
}

/// The device the setting names, `default` for none.
fn current(editor: &Editor) -> &str {
    match editor.settings.audio_device.as_str() {
        "" => DEFAULT,
        name => name,
    }
}

fn mark(name: &str, current: &str) -> &'static str {
    if name == current { "*" } else { " " }
}

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<AudioDevices>()?;
    registry.add::<AudioDevice>()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::cmd::testing::{ex, setup};
    use crate::state::VimMode;

    #[test]
    fn devices_lists_default_first_marking_the_current() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "audio_devices");
        let overlay = core.editor.modal.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Audio devices");
        assert_eq!(overlay.rows, ["* default"]);
        assert_eq!(core.editor.modal.mode, VimMode::Overlay);
    }

    #[test]
    fn an_unplugged_saved_device_is_still_listed_and_marked() {
        let (mut core, registry) = setup(1);
        core.editor
            .settings
            .set_by_name("audio_device", "USB Headset")
            .unwrap();
        ex(&mut core, &registry, "ad");
        let overlay = core.editor.modal.overlay.clone().unwrap();
        assert_eq!(overlay.rows, ["  default", "* USB Headset"]);
    }

    #[test]
    fn device_keeps_a_name_with_spaces_and_default_clears_it() {
        let (mut core, registry) = setup(1);
        ex(
            &mut core,
            &registry,
            "audio_device Built-in Audio Analog Stereo",
        );
        assert_eq!(
            core.editor.settings.audio_device,
            "Built-in Audio Analog Stereo"
        );
        ex(&mut core, &registry, "audio_device default");
        assert_eq!(core.editor.settings.audio_device, "");
    }

    #[test]
    fn enter_in_the_popup_picks_the_whole_row_and_moves_the_mark() {
        let (mut core, registry) = setup(1);
        core.editor
            .settings
            .set_by_name("audio_device", "USB Headset")
            .unwrap();
        ex(&mut core, &registry, "audio_devices");
        ex(&mut core, &registry, "audio_device default");
        let overlay = core.editor.modal.overlay.clone().unwrap();
        assert_eq!(overlay.rows, ["* default", "  USB Headset"]);
        assert_eq!(overlay.enter_arg(), Some("default"));
    }
}
