use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalCode {
    PortNotLocalhost,
    SealedCellMount,
    NameNotOurs,
    NameTaken,
    WallNetwork,
    WallMount,
    WallClone,
    /// An OpenShell policy file changed after it was previewed.
    PolicyChanged,
    ParentMissing,
    ParentWall,
    ParentCannotHost,
    ParentSealed,
    NestedPort,
    NestedMount,
    TooDeep,
    CloneHost,
    ChildTooBig,
    /// A size of 0, which docker reads as no limit at all.
    NoLimit,
    /// More than the cell's backend can give one cell.
    CellTooBig,
    RuncSealed,
    OpenContainerHere,
    CloneSourceMissing,
    CloneHasCells,
    /// Only a running cell can be verified, and verifying starts nothing.
    CellNotRunning,
    /// A bubblewrap cell has no network to fence, so it is always sealed.
    ProcessCellOpen,
    /// A person is viewing the screen an agent tried to drive.
    ScreenInUse,
    /// No Firefox with the Adytum hand is running in the desktop cell.
    NoBrowser,
    /// An allowlist names an address no cell may reach, such as a cloud's
    /// metadata service or this machine.
    EgressNever,
    /// An allowlist names a model provider's API and the caller did not say so.
    EgressModelApi,
    /// An allowlist for a cell that has a network of its own.
    EgressOpenCell,
}

impl RefusalCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PortNotLocalhost => "port_not_localhost",
            Self::SealedCellMount => "sealed_cell_mount",
            Self::NameNotOurs => "name_not_ours",
            Self::NameTaken => "name_taken",
            Self::WallNetwork => "wall_network",
            Self::WallMount => "wall_mount",
            Self::WallClone => "wall_clone",
            Self::PolicyChanged => "policy_changed",
            Self::ParentMissing => "parent_missing",
            Self::ParentWall => "parent_wall",
            Self::ParentCannotHost => "parent_cannot_host",
            Self::ParentSealed => "parent_sealed",
            Self::NestedPort => "nested_port",
            Self::NestedMount => "nested_mount",
            Self::TooDeep => "too_deep",
            Self::CloneHost => "clone_host",
            Self::ChildTooBig => "child_too_big",
            Self::NoLimit => "no_limit",
            Self::CellTooBig => "cell_too_big",
            Self::RuncSealed => "runc_sealed",
            Self::OpenContainerHere => "open_container_here",
            Self::CloneSourceMissing => "clone_source_missing",
            Self::CloneHasCells => "clone_has_cells",
            Self::CellNotRunning => "cell_not_running",
            Self::ProcessCellOpen => "process_cell_open",
            Self::ScreenInUse => "screen_in_use",
            Self::NoBrowser => "no_browser",
            Self::EgressNever => "egress_never",
            Self::EgressModelApi => "egress_model_api",
            Self::EgressOpenCell => "egress_open_cell",
        }
    }
}

/// A rule said no: a code to match on, what was refused and why, and what
/// to change. Generic over the code so other tools keep their own rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal<C = RefusalCode> {
    pub code: C,
    pub message: String,
    pub fix: String,
}

impl<C> Refusal<C> {
    pub fn new(code: C, message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self { code, message: message.into(), fix: fix.into() }
    }
}

impl<C> fmt::Display for Refusal<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.message, self.fix)
    }
}

impl<C: fmt::Debug> std::error::Error for Refusal<C> {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_travel_as_their_stable_names() {
        let pairs = [
            (RefusalCode::PortNotLocalhost, "port_not_localhost"),
            (RefusalCode::SealedCellMount, "sealed_cell_mount"),
            (RefusalCode::NameNotOurs, "name_not_ours"),
            (RefusalCode::NameTaken, "name_taken"),
            (RefusalCode::WallNetwork, "wall_network"),
            (RefusalCode::WallMount, "wall_mount"),
            (RefusalCode::WallClone, "wall_clone"),
            (RefusalCode::PolicyChanged, "policy_changed"),
            (RefusalCode::ParentMissing, "parent_missing"),
            (RefusalCode::ParentWall, "parent_wall"),
            (RefusalCode::ParentCannotHost, "parent_cannot_host"),
            (RefusalCode::ParentSealed, "parent_sealed"),
            (RefusalCode::NestedPort, "nested_port"),
            (RefusalCode::NestedMount, "nested_mount"),
            (RefusalCode::TooDeep, "too_deep"),
            (RefusalCode::CloneHost, "clone_host"),
            (RefusalCode::ChildTooBig, "child_too_big"),
            (RefusalCode::NoLimit, "no_limit"),
            (RefusalCode::CellTooBig, "cell_too_big"),
            (RefusalCode::RuncSealed, "runc_sealed"),
            (RefusalCode::OpenContainerHere, "open_container_here"),
            (RefusalCode::CloneSourceMissing, "clone_source_missing"),
            (RefusalCode::CloneHasCells, "clone_has_cells"),
            (RefusalCode::CellNotRunning, "cell_not_running"),
            (RefusalCode::ProcessCellOpen, "process_cell_open"),
            (RefusalCode::ScreenInUse, "screen_in_use"),
            (RefusalCode::NoBrowser, "no_browser"),
            (RefusalCode::EgressNever, "egress_never"),
            (RefusalCode::EgressModelApi, "egress_model_api"),
            (RefusalCode::EgressOpenCell, "egress_open_cell"),
        ];
        for (code, text) in pairs {
            assert_eq!(code.as_str(), text);
            assert_eq!(serde_json::to_string(&code).unwrap(), format!("\"{text}\""));
            assert_eq!(serde_json::from_str::<RefusalCode>(&format!("\"{text}\"")).unwrap(), code);
        }
        assert!(serde_json::from_str::<RefusalCode>("\"NameTaken\"").is_err());
    }

    #[test]
    fn a_refusal_reads_back_what_it_wrote_with_any_code() {
        let r = Refusal::new(RefusalCode::WallClone, "No.", "Pick a cell behind the same wall.");
        let text = serde_json::to_string(&r).unwrap();
        assert_eq!(text, r#"{"code":"wall_clone","message":"No.","fix":"Pick a cell behind the same wall."}"#);
        assert_eq!(serde_json::from_str::<Refusal>(&text).unwrap(), r);

        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Theirs {
            SecondSeat,
        }
        let theirs = Refusal::new(Theirs::SecondSeat, "Open elsewhere.", "Close it there.");
        let back: Refusal<Theirs> = serde_json::from_str(&serde_json::to_string(&theirs).unwrap()).unwrap();
        assert_eq!(back, theirs);
        assert!(serde_json::from_str::<Refusal<Theirs>>(r#"{"code":"wall_clone","message":"m","fix":"f"}"#).is_err(), "a code the type lacks");
    }

    #[test]
    fn a_refusal_reads_as_its_message_then_its_fix() {
        let r = Refusal::new(RefusalCode::NameTaken, "That name is taken.", "Pick another.");
        assert_eq!(r.to_string(), "That name is taken. Pick another.");
    }
}
