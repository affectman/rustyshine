//! Input as the platform receives it, and the feedback it sends to a gamepad.
pub const MAX_TOUCH_CONTACTS: usize = crate::input::MAX_TOUCH_CONTACTS;

#[derive(Default, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct Gamepad {
    pub index: u16,
    pub button_flags: u32,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left_stick: (i16, i16),
    pub right_stick: (i16, i16),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
#[derive(serde::Deserialize, serde::Serialize)]
pub enum MotionSensor {
    Accelerometer = 1,
    Gyroscope = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum TouchAction {
    Down,
    Up,
    Move,
    Cancel,
    CancelAll,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum PointerAction {
    Hover,
    Down,
    Up,
    Move,
    Cancel,
    Buttons,
    Leave,
    CancelAll,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct PointerSample {
    pub x: f32,
    pub y: f32,
    pub pressure: f32,
    pub major: f32,
    pub minor: f32,
    pub rotation: Option<u16>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum GamepadFeedback {
    Rumble {
        index: u16,
        low: u16,
        high: u16,
    },
    MotionRequest {
        index: u16,
        sensor: MotionSensor,
        rate_hz: u16,
    },
    /// The motors behind the triggers of Xbox One and Series pads.
    TriggerRumble {
        index: u16,
        left: u16,
        right: u16,
    },
    /// The light bar colour a game chose for a PlayStation pad.
    Led {
        index: u16,
        red: u8,
        green: u8,
        blue: u8,
    },
}
/// The client controller's battery, as Moonlight reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum BatteryState {
    Unknown,
    /// A wired pad without a battery.
    NotPresent,
    Discharging,
    Charging,
    /// On power but not charging.
    NotCharging,
    Full,
}
#[derive(serde::Deserialize, serde::Serialize)]
pub enum InputEvent {
    KeyDown {
        keycode: u32,
    },
    KeyUp {
        keycode: u32,
    },
    Text {
        value: String,
    },
    MouseMoveRelative {
        dx: i16,
        dy: i16,
    },
    MouseMoveAbsolute {
        x: i16,
        y: i16,
        screen_width: i16,
        screen_height: i16,
    },
    MouseButtonDown {
        button: u32,
    },
    MouseButtonUp {
        button: u32,
    },
    ScrollVertical {
        amount: i16,
    },
    ScrollHorizontal {
        amount: i16,
    },
    Pen {
        action: PointerAction,
        tool: u8,
        buttons: u8,
        tilt: Option<u8>,
        sample: PointerSample,
    },
    Touch {
        action: PointerAction,
        pointer: u32,
        sample: PointerSample,
    },
    /// Local refresh of active synthetic contacts. No wire action maps to this event.
    RefreshPointers,
    GamepadArrival {
        index: u16,
        kind: u8,
        capabilities: u16,
        supported_buttons: u32,
    },
    GamepadUpdate(Gamepad),
    GamepadMotion {
        index: u16,
        sensor: MotionSensor,
        /// Acceleration in m/s² (including gravity) or angular speed in degrees/s.
        axes: [f32; 3],
    },
    GamepadTouch {
        index: u16,
        action: TouchAction,
        pointer: u32,
        x: f32,
        y: f32,
    },
    GamepadBattery {
        index: u16,
        state: BatteryState,
        /// 0-100, `None` when the client does not know.
        percent: Option<u8>,
    },
    GamepadDisconnected {
        index: u16,
    },
}
