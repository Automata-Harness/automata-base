//! The registry the daemon holds, and the one chokepoint every call passes.
//!
//! An adapter is a capability surface: whatever it can ask of a target, it can
//! ask of somebody's desktop. So a call does not reach an adapter because a
//! caller named it - it reaches one because [`Apps`] asked a [`Gate`] first, and
//! the gate is the permission broker in production
//! (`crates/replen-daemon/src/apps.rs`). There is no second path: the adapters live
//! in a private field and the only public methods are the protocol's eight
//! verbs, each of which begins with the same authorization.
//!
//! # Why the gate comes before the lookup
//!
//! A caller that may not drive a target learns nothing about whether the target
//! exists. That ordering costs one decision on a call that would have been
//! [`AppError::UnknownTarget`] anyway, and it is the difference between a
//! refusal that says "not allowed" and one that enumerates somebody's running
//! applications to a caller with no business asking.
//!
//! # The declared action set
//!
//! A target declares the actions it allows, and an action outside that set is
//! refused by name before the adapter is asked. A generic "call anything" bridge
//! is a foot-gun: the declaration is what makes `app.describe` a contract rather
//! than a menu, and the refusal quotes the action and the declared set so a
//! caller can correct itself without guessing.
//!
//! # One wait, one deadline
//!
//! [`Apps::wait_for`] is the only wait, and a deadline of zero is refused because
//! a wait with no bound is a `sleep` wearing a predicate. The elapsed time is
//! checked against the deadline after the adapter returns, so an adapter that
//! overran is a refusal naming both numbers rather than an answer that quietly
//! took longer than the caller allowed.

use std::sync::Arc;

use crate::replen_proto::app::{
    AppAct, AppActed, AppDescribed, AppInspect, AppObserve, AppObserved, AppSnapshot,
    AppSnapshotTaken, AppStep, AppStepped, AppTarget, AppTree, AppWaitFor, AppWaited,
};

use crate::replen_app::CONTROL_ACTION;
use crate::replen_app::adapter::{Adapter, AppError};

/// A permission decision about driving one target.
///
/// It is a trait rather than a struct because the decision is the broker's and
/// this crate must not know what a policy is: the daemon implements it over
/// `crate::replen_permissions::Broker`, a test implements it over a constant. One
/// implementation is the product; the other is the refusal the test watches
/// fire.
pub trait Gate: Send + Sync {
    /// Whether this caller may drive `target`.
    ///
    /// # Errors
    ///
    /// [`Denial`] naming the action, the target and the broker's own sentence
    /// when the decision is not an allow.
    fn control(&self, target: &str) -> Result<(), Denial>;
}

/// A refusal to let a caller drive a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Denial {
    /// The action the broker decided.
    pub action: String,
    /// The target, as the resource.
    pub resource: String,
    /// The broker's own sentence.
    pub reason: String,
}

impl Denial {
    /// A denial of `app.control` on `target`, with the broker's reason.
    #[must_use]
    pub fn new(target: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            action: CONTROL_ACTION.to_owned(),
            resource: target.into(),
            reason: reason.into(),
        }
    }
}

/// A monotonic millisecond clock.
///
/// The one thing this crate reads the clock for is the wait's deadline, and it
/// is a trait so a test can prove the overrun refusal without waiting.
pub trait Clock: Send + Sync {
    /// Milliseconds since an arbitrary origin. Only differences are meaningful.
    fn now_ms(&self) -> u64;
}

/// The process's own clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| {
                u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
            })
    }
}

/// Every adapter this daemon can reach, behind one gate.
#[derive(Default)]
pub struct Apps {
    adapters: Vec<Arc<dyn Adapter>>,
    clock: Option<Arc<dyn Clock>>,
}

impl Apps {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same registry reading the wait deadline from `clock`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Add one adapter. Targets are resolved by name across every adapter, so
    /// two adapters that name the same target are two answers to one name -
    /// [`Apps::targets`] reports the first and a duplicate is the adapter
    /// author's bug, not a merge.
    pub fn register(&mut self, adapter: Arc<dyn Adapter>) -> &mut Self {
        self.adapters.push(adapter);
        self
    }

    /// Whether any adapter is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.adapters.is_empty()
    }

    /// Every target, in name order.
    ///
    /// # Errors
    ///
    /// The first adapter's own refusal: a session bus that is not there is a
    /// [`AppError::Failed`] naming it, never an empty list.
    pub fn targets(&self) -> Result<Vec<AppTarget>, AppError> {
        let mut targets = Vec::new();
        for adapter in &self.adapters {
            targets.extend(adapter.targets()?);
        }
        targets.sort_by(|left, right| left.target.cmp(&right.target));
        targets.dedup_by(|left, right| left.target == right.target);
        Ok(targets)
    }

    /// One target's declared vocabulary.
    ///
    /// # Errors
    ///
    /// [`AppError::Denied`] when the gate refuses, and the adapter's own
    /// refusals otherwise.
    pub fn describe(&self, gate: &dyn Gate, target: &str) -> Result<AppDescribed, AppError> {
        let adapter = self.open(gate, target)?;
        adapter.describe(target)
    }

    /// One bounded read of a target's tree.
    ///
    /// # Errors
    ///
    /// [`AppError::Denied`] when the gate refuses, and the adapter's own
    /// refusals otherwise.
    pub fn inspect(&self, gate: &dyn Gate, params: &AppInspect) -> Result<AppTree, AppError> {
        let adapter = self.open(gate, &params.target)?;
        adapter.inspect(params)
    }

    /// Act once, and answer the typed postcondition.
    ///
    /// The gate decides first, then the target's declaration decides whether the
    /// action is one it offers, and only then is the adapter asked.
    ///
    /// # Errors
    ///
    /// [`AppError::Denied`], [`AppError::UndeclaredAction`], and the adapter's
    /// own refusals.
    pub fn act(&self, gate: &dyn Gate, params: &AppAct) -> Result<AppActed, AppError> {
        let adapter = self.open(gate, &params.target)?;
        let described = adapter.describe(&params.target)?;
        if !described.actions.contains(&params.action) {
            return Err(AppError::UndeclaredAction {
                target: params.target.clone(),
                action: params.action.clone(),
                declared: described.actions,
            });
        }
        adapter.act(params)
    }

    /// An artifact, or a value.
    ///
    /// # Errors
    ///
    /// [`AppError::Denied`] when the gate refuses, and the adapter's own
    /// refusals otherwise.
    pub fn observe(&self, gate: &dyn Gate, params: &AppObserve) -> Result<AppObserved, AppError> {
        let adapter = self.open(gate, &params.target)?;
        adapter.observe(params)
    }

    /// Advance a steppable target.
    ///
    /// # Errors
    ///
    /// [`AppError::Denied`], [`AppError::InvalidArgument`] for a tick count of
    /// zero, [`AppError::NotSteppable`], and the adapter's own refusals.
    pub fn step(&self, gate: &dyn Gate, params: &AppStep) -> Result<AppStepped, AppError> {
        let adapter = self.open(gate, &params.target)?;
        if params.ticks == 0 {
            return Err(AppError::invalid(
                "ticks",
                "a step that advances nothing is an inspect: name at least one tick",
            ));
        }
        adapter.step(params)
    }

    /// A replayable artifact of one target's state.
    ///
    /// # Errors
    ///
    /// [`AppError::Denied`] when the gate refuses, and the adapter's own
    /// refusals otherwise.
    pub fn snapshot(
        &self,
        gate: &dyn Gate,
        params: &AppSnapshot,
    ) -> Result<AppSnapshotTaken, AppError> {
        let adapter = self.open(gate, &params.target)?;
        adapter.snapshot(params)
    }

    /// Wait for a predicate, bounded by the caller's deadline.
    ///
    /// # Errors
    ///
    /// [`AppError::Denied`], [`AppError::InvalidArgument`] for a deadline of
    /// zero, [`AppError::Failed`] when the adapter overran its deadline, and the
    /// adapter's own refusals.
    pub fn wait_for(&self, gate: &dyn Gate, params: &AppWaitFor) -> Result<AppWaited, AppError> {
        let adapter = self.open(gate, &params.target)?;
        if params.deadline_ms == 0 {
            return Err(AppError::invalid(
                "deadline_ms",
                "a wait with no deadline is a sleep: name the bound you can afford",
            ));
        }
        let clock = self.clock.clone();
        let started = clock.as_ref().map(|clock| clock.now_ms());
        let waited = adapter.wait_for(params)?;
        if let (Some(clock), Some(started)) = (clock.as_ref(), started) {
            let elapsed = clock.now_ms().saturating_sub(started);
            if elapsed > params.deadline_ms {
                return Err(AppError::failed(
                    &params.target,
                    format!(
                        "the adapter waited {elapsed} ms past the {} ms deadline",
                        params.deadline_ms
                    ),
                ));
            }
        }
        Ok(waited)
    }

    /// The gate's answer, then the adapter that owns `target`.
    ///
    /// The order is the whole design: a caller that may not drive a target
    /// learns nothing about whether it exists.
    fn open(&self, gate: &dyn Gate, target: &str) -> Result<&Arc<dyn Adapter>, AppError> {
        if let Err(denial) = gate.control(target) {
            return Err(AppError::Denied {
                action: denial.action,
                resource: denial.resource,
                reason: denial.reason,
            });
        }
        self.adapters
            .iter()
            .find(|adapter| {
                adapter
                    .targets()
                    .is_ok_and(|targets| targets.iter().any(|known| known.target == target))
            })
            .ok_or_else(|| AppError::UnknownTarget {
                target: target.to_owned(),
                known: self.known_targets(),
            })
    }

    /// Every target name, best effort, for a refusal's detail.
    fn known_targets(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .adapters
            .iter()
            .filter_map(|adapter| adapter.targets().ok())
            .flatten()
            .map(|target| target.target)
            .collect();
        names.sort();
        names.dedup();
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_proto::app::{
        ActVia, AppHello, AppNode, AppPostcondition, Coupling, Predicate, PredicateOn, StepMode,
    };
    use std::collections::BTreeMap;

    /// A gate that allows everything, and one that allows nothing.
    struct Always;
    struct Never;

    impl Gate for Always {
        fn control(&self, _target: &str) -> Result<(), Denial> {
            Ok(())
        }
    }

    impl Gate for Never {
        fn control(&self, target: &str) -> Result<(), Denial> {
            Err(Denial::new(
                target,
                "no rule allows app.control for this target",
            ))
        }
    }

    struct Fixture;

    impl Adapter for Fixture {
        fn hello(&self) -> AppHello {
            AppHello {
                name: String::from("fixture"),
                version: String::from("0.1.0"),
                kind: String::from("fixture"),
                capabilities: vec![String::from("inspect"), String::from("act")],
                step_mode: StepMode::Pause,
                profile: None,
            }
        }

        fn targets(&self) -> Result<Vec<AppTarget>, AppError> {
            Ok(vec![AppTarget {
                target: String::from("fixture"),
                kind: String::from("fixture"),
                step_mode: StepMode::Pause,
                capabilities: vec![String::from("inspect")],
            }])
        }

        fn describe(&self, target: &str) -> Result<AppDescribed, AppError> {
            Ok(AppDescribed {
                target: target.to_owned(),
                hello: self.hello(),
                actions: vec![String::from("press")],
                observations: Vec::new(),
                permissions: vec![String::from(CONTROL_ACTION)],
            })
        }

        fn inspect(&self, params: &AppInspect) -> Result<AppTree, AppError> {
            Ok(AppTree {
                target: params.target.clone(),
                level: Coupling::Tree,
                nodes: vec![AppNode::leaf("n1", "push button", "ok")],
                truncated: false,
                absent: None,
                fallback: None,
            })
        }

        fn act(&self, params: &AppAct) -> Result<AppActed, AppError> {
            let post = AppPostcondition::met("state", "pressed");
            Ok(AppActed {
                target: params.target.clone(),
                action: params.action.clone(),
                ok: post.satisfied,
                via: ActVia::Element,
                post,
            })
        }

        fn observe(&self, params: &AppObserve) -> Result<AppObserved, AppError> {
            Err(AppError::Unsupported {
                target: params.target.clone(),
                verb: params.what.as_str().to_owned(),
                capabilities: self.hello().capabilities,
            })
        }

        fn step(&self, params: &AppStep) -> Result<AppStepped, AppError> {
            Ok(AppStepped {
                target: params.target.clone(),
                tick: u64::from(params.ticks),
                digest: String::from("0"),
            })
        }

        fn snapshot(&self, params: &AppSnapshot) -> Result<AppSnapshotTaken, AppError> {
            Err(AppError::failed(
                &params.target,
                "the fixture holds no state",
            ))
        }

        fn wait_for(&self, params: &AppWaitFor) -> Result<AppWaited, AppError> {
            Ok(AppWaited {
                target: params.target.clone(),
                satisfied: params.predicate.expect == "ready",
                waited_ms: 1,
                level: Coupling::Tree,
            })
        }
    }

    fn apps() -> Apps {
        let mut apps = Apps::new();
        apps.register(Arc::new(Fixture));
        apps
    }

    #[test]
    fn a_refused_target_is_refused_before_it_is_looked_up() {
        // The gate is asked first, so an unlisted target under a permissive gate
        // is the only way to learn a name does not exist.
        let apps = apps();
        let denied = apps.inspect(
            &Never,
            &AppInspect {
                target: String::from("desktop-1"),
                ..AppInspect::default()
            },
        );
        assert!(
            matches!(denied, Err(AppError::Denied { ref resource, .. }) if resource == "desktop-1"),
            "unexpected: {denied:?}"
        );
        let unknown = apps.inspect(
            &Always,
            &AppInspect {
                target: String::from("desktop-1"),
                ..AppInspect::default()
            },
        );
        assert!(
            matches!(unknown, Err(AppError::UnknownTarget { ref known, .. }) if known == &vec![String::from("fixture")]),
            "unexpected: {unknown:?}"
        );
    }

    #[test]
    fn an_undeclared_action_is_refused_before_the_adapter_is_asked() {
        let apps = apps();
        let mut args = BTreeMap::new();
        args.insert(
            String::from("path"),
            crate::replen_proto::Value::String(String::from("n1")),
        );
        let error = apps.act(
            &Always,
            &AppAct {
                target: String::from("fixture"),
                action: String::from("detonate"),
                args,
            },
        );
        assert!(
            matches!(error, Err(AppError::UndeclaredAction { ref declared, .. }) if declared == &vec![String::from("press")]),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn a_step_of_zero_ticks_and_a_wait_of_zero_ms_are_refused() {
        let apps = apps();
        let step = apps.step(
            &Always,
            &AppStep {
                target: String::from("fixture"),
                ticks: 0,
            },
        );
        assert!(matches!(
            step,
            Err(AppError::InvalidArgument { field: "ticks", .. })
        ));
        let wait = apps.wait_for(
            &Always,
            &AppWaitFor {
                target: String::from("fixture"),
                predicate: Predicate {
                    on: PredicateOn::Tree,
                    expect: String::from("ready"),
                },
                deadline_ms: 0,
            },
        );
        assert!(matches!(
            wait,
            Err(AppError::InvalidArgument {
                field: "deadline_ms",
                ..
            })
        ));
    }

    #[test]
    fn every_verb_refuses_a_target_nobody_can_drive() {
        let apps = apps();
        let target = String::from("fixture");
        assert!(matches!(
            apps.describe(&Never, &target),
            Err(AppError::Denied { .. })
        ));
        assert!(matches!(
            apps.observe(
                &Never,
                &AppObserve {
                    target: target.clone(),
                    what: crate::replen_proto::app::Observation::Screenshot,
                }
            ),
            Err(AppError::Denied { .. })
        ));
        assert!(matches!(
            apps.snapshot(
                &Never,
                &AppSnapshot {
                    target: target.clone()
                }
            ),
            Err(AppError::Denied { .. })
        ));
        assert!(matches!(
            apps.act(
                &Never,
                &AppAct {
                    target,
                    action: String::from("press"),
                    args: BTreeMap::new(),
                }
            ),
            Err(AppError::Denied { .. })
        ));
    }
}
