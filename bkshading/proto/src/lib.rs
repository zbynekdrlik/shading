//! `bkshading-proto` — the shared, IO-free core of the bkshading shading-control
//! system (issue 808).
//!
//! Depended on by BOTH the `bkshading` aggregation service and the `bkshading-relay`, so
//! the wire protocol and the Blackmagic camera mapping have exactly ONE source
//! of truth (the owner explicitly flagged the MVP's Python-vs-Kotlin duplicate-truth
//! drift). Nothing here does process IO or networking:
//!   - [`bluetooth`] — the Orange's Bluetooth controls: transport switch + web pairing (shading#45).
//!   - [`ble_color`] — the colour corrector over Bluetooth LE: reports to state, a write to packets
//!     (shading#83).
//!   - [`ble_read`] — live state from the camera's Bluetooth LE notifications + BLE write planning
//!     (shading#45).
//!   - [`ccp`] — the Blackmagic Camera Control Protocol packet codec (BLE, shading#45).
//!   - [`chart`] — matching the cameras with a ColorChecker Classic (shading#86).
//!   - [`color`] — the camera's colour corrector: values, ranges, writes, the RAW codec (shading#83).
//!   - [`control`] — whether the panel can control a camera, and why not (shading#14).
//!   - [`lut`] — the camera's display LUT state and the check against the venue's (shading#47).
//!   - [`layout`] — the venue's panel layout: block order and hidden blocks (shading#16).
//!   - [`lifecycle`] — the panel's page-lifecycle log: why a panel went silent (shading#44).
//!   - [`mapping`] — pure camera-value conversions (aperture grid, shutter angle, frame rate).
//!   - [`record`] — recording on the cameras' cards: the state, the calls, the alarms (shading#87).
//!   - [`rest`] — the Blackmagic camera REST API paths and JSON shapes (shading#6).
//!   - [`rig`] — the rig-service contract v2: `GET /api/status`, `PUT /api/state` (shading#54).
//!   - [`scene`] — the scene of an event, from Companion, and the stage lights (shading#136).
//!   - [`settings`] — the venue's settings the panel changes (shading#98).
//!   - [`skin`] — the skin helper: the face's colour, the proposal, the reference (shading#85).
//!   - [`usage`] — per-control UI usage: the panel's events, their checks and the summary (shading#43).
//!   - [`view`] — the layout of the shading picture: what `/view` hears and may ask for (shading#82).
//!   - [`read`] — pure assembly of live state from the REST answers + pure write planning.
//!   - [`wire`] — the serde JSON types exchanged between web panel, service, and relay.

pub mod ble_color;
pub mod ble_read;
pub mod bluetooth;
pub mod ccp;
pub mod chart;
pub mod color;
pub mod control;
pub mod control_info;
pub mod grade;
pub mod layout;
pub mod lifecycle;
pub mod lut;
pub mod mapping;
pub mod presence;
pub mod preset;
pub mod read;
pub mod record;
pub mod rest;
pub mod rig;
pub mod scene;
pub mod settings;
pub mod skin;
pub mod usage;
pub mod view;
pub mod wire;

pub use layout::{LayoutDoc, LayoutPut, LayoutRefusal};
pub use read::{
    not_applied_keys, params_and_caps, plan_writes, FpsNotSettable, RestWrite, WriteBasis,
};
pub use rest::RestRead;
pub use wire::{
    resolve_grab, Aggregate, CameraCaps, CameraView, ControlStatus, FpsSync, GrabResolution,
    OfflineReason, RegistrationView, RelayState, ServerMsg, SetRequest, ShadingParams, Transport,
};

/// The bkshading protocol version — bumped when the wire types change incompatibly.
pub const PROTOCOL_VERSION: u32 = 1;
