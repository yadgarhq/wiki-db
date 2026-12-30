//! Whether the PROJECT read arm is on (ADR-1672; wiki plan WO18 (g), as memory MO17 (a)).
//!
//! wiki-db reads no membership table (D3). A PROJECT page is readable by
//! the members of its project only because the gateway refuses a caller who
//! is not a member before the call reaches here. Project validation always
//! enforces membership (ADR-1785), so there is no `mode` knob. The gateway
//! checks org grants only when its `projectValidation.orgGrants` is
//! `enforcing`; under `counting` it lets a caller without a grant through and
//! counts it. So this module serves the arm only when its own chart states
//! `orgGrants` as `enforcing`, and otherwise a PROJECT page reads as
//! owner-only.
//!
//! **NO DEFAULT (ADR-0569).** The variable is rendered by the chart from a
//! required value. An absent, empty or unknown value refuses the boot, naming
//! the variable: a default here would be a guess about another module's
//! configuration, and the safe-looking guess (`counting`) would silently hide
//! every PROJECT page from the people it was shared with.

/// The chart's `projectValidation.orgGrants`.
pub const ORG_GRANTS: &str = "PROJECT_VALIDATION_ORG_GRANTS";

/// The PROJECT arm, on or off for the life of the process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectArm {
    /// `orgGrants` states `enforcing`: a PROJECT page reads inside its project.
    On,
    /// `orgGrants` states `counting`: a PROJECT page reads as owner-only.
    Off,
}

impl ProjectArm {
    pub fn is_on(self) -> bool {
        self == ProjectArm::On
    }

    /// Read the knob. On only when it states `enforcing`: membership alone
    /// does not admit an org-project reader whose team grant is unchecked.
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let on = enforcing(&env, ORG_GRANTS, "projectValidation.orgGrants")?;
        Ok(if on { ProjectArm::On } else { ProjectArm::Off })
    }
}

fn enforcing(
    env: &impl Fn(&str) -> Option<String>,
    key: &str,
    value: &str,
) -> Result<bool, String> {
    match env(key).as_deref() {
        Some("enforcing") => Ok(true),
        Some("counting") => Ok(false),
        Some(other) => Err(format!(
            "{key} is {other:?}; it must be \"counting\" or \"enforcing\". Set the chart's \
             `{value}` to what the gateway's own `{value}` states."
        )),
        None => Err(format!(
            "{key} is unset. wiki-db has no default for it (ADR-0569): set the chart's \
             `{value}` to what the gateway's own `{value}` states."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(grants: Option<&'static str>) -> impl Fn(&str) -> Option<String> {
        move |key| match key {
            ORG_GRANTS => grants.map(String::from),
            // A stale chart may still render the removed variable; it must not matter.
            "PROJECT_VALIDATION_MODE" => Some("counting".to_string()),
            _ => None,
        }
    }

    #[test]
    fn org_grants_enforcing_alone_turns_the_arm_on() {
        assert_eq!(
            ProjectArm::from_env(env(Some("enforcing"))),
            Ok(ProjectArm::On)
        );
    }

    #[test]
    fn org_grants_counting_turns_the_arm_off() {
        assert_eq!(
            ProjectArm::from_env(env(Some("counting"))),
            Ok(ProjectArm::Off)
        );
    }

    #[test]
    fn an_absent_knob_refuses_naming_the_variable() {
        let err = ProjectArm::from_env(env(None)).unwrap_err();
        assert!(err.contains(ORG_GRANTS), "{err}");
        assert!(!err.contains("projectValidation.mode"), "{err}");
    }

    #[test]
    fn an_unknown_or_empty_value_refuses() {
        for bad in ["", "Enforcing", "on", "true"] {
            let err = ProjectArm::from_env(env(Some(bad))).unwrap_err();
            assert!(err.contains(ORG_GRANTS), "{bad:?}: {err}");
            assert!(!err.contains("mode"), "{bad:?}: {err}");
        }
    }
}
