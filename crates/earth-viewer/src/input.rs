use bevy::ecs::resource::Resource;

/// Whether the globe's controls and a camera script can read input. An embedded
/// host can disable input while the person operates its own interface.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct EarthInput {
    pub enabled: bool,
}

impl Default for EarthInput {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Input channels reserved by the standalone page's controls this frame.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ControlCapture {
    pub pointer: bool,
    pub keyboard: bool,
}

impl ControlCapture {
    pub(crate) fn allows_pointer(self, input: EarthInput) -> bool {
        input.enabled && !self.pointer
    }

    pub(crate) fn allows_keyboard(self, input: EarthInput) -> bool {
        input.enabled && !self.keyboard
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_capture_reserves_only_its_input_channel() {
        let input = EarthInput::default();
        let focused = ControlCapture {
            keyboard: true,
            ..Default::default()
        };
        assert!(focused.allows_pointer(input));
        assert!(!focused.allows_keyboard(input));

        let hovered = ControlCapture {
            pointer: true,
            ..Default::default()
        };
        assert!(!hovered.allows_pointer(input));
        assert!(hovered.allows_keyboard(input));
    }

    #[test]
    fn embedded_host_switch_still_owns_both_channels() {
        let capture = ControlCapture::default();
        assert!(capture.allows_pointer(EarthInput::default()));
        assert!(capture.allows_keyboard(EarthInput::default()));
        let disabled = EarthInput { enabled: false };
        assert!(!capture.allows_pointer(disabled));
        assert!(!capture.allows_keyboard(disabled));
    }
}
