//! Services: packages that run in the background, started at boot and supervised.
//!
//! Not in plans.md. The requirement is "some sort of systemd", and the part of systemd
//! that matters here is small and well understood: something has to decide *what starts
//! at boot*, *in what order*, and *what happens when it dies*. Before this, boot order
//! was a list in `system.toml` and a crashed background package simply stayed dead.
//!
//! What is deliberately not copied: sockets, targets, cgroups, timers, journald. RetrOS
//! is single-threaded, one process, with no users and no network namespaces, so almost
//! everything systemd exists to solve does not apply here.
//!
//! A service is an ordinary package with a `[service]` table:
//!
//! ```toml
//! [service]
//! autostart = true
//! restart = "on-failure"       # never | on-failure | always
//! after = ["desktop-interface"]
//! description = "Desktop wallpaper"
//! ```
//!
//! Being a service changes nothing about the sandbox. It is a scheduling declaration,
//! not a privilege.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::registry::Registry;

/// What to do when a service stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    /// Leave it stopped. The right default: an app that exits on purpose should stay
    /// exited, and a restart loop is worse than a stopped service.
    #[default]
    Never,
    /// Restart only when it crashed, not when it exited cleanly.
    OnFailure,
    Always,
}

impl RestartPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::OnFailure => "on-failure",
            Self::Always => "always",
        }
    }

    fn should_restart(self, crashed: bool) -> bool {
        match self {
            Self::Never => false,
            Self::OnFailure => crashed,
            Self::Always => true,
        }
    }
}

/// The `[service]` table of a `package.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceSection {
    /// Start this package at boot.
    pub autostart: bool,
    pub restart: RestartPolicy,
    /// Package ids that must be started before this one.
    pub after: Vec<String>,
    pub description: String,
}

/// What a service is doing right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    Stopped,
    Running,
    /// Stopped after crashing, and not restarted -- either the policy said not to, or it
    /// exhausted its restart budget.
    Failed,
}

impl ServiceState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Running => "running",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServiceStatus {
    pub package_id: String,
    pub description: String,
    pub state: ServiceState,
    pub enabled: bool,
    pub restart: RestartPolicy,
    /// How many times it has been restarted after dying.
    pub restarts: u32,
    /// Why it last failed, when it did.
    pub last_error: String,
}

/// A service that crashes immediately and restarts forever would spin the frame loop and
/// fill the log. After this many restarts it is left failed until started by hand.
pub const MAX_RESTARTS: u32 = 5;

#[derive(Debug, Clone, Default)]
struct Entry {
    state: ServiceState,
    restarts: u32,
    last_error: String,
    /// Set by `disable`, persisted in `system.toml`.
    disabled: bool,
    /// Set when a human asked for this service to stop. Without it the restart policy
    /// would immediately undo the request, which is the classic supervisor bug.
    manual_stop: bool,
}

impl Default for ServiceState {
    fn default() -> Self {
        Self::Stopped
    }
}

/// Tracks every service's state. Owns no packages and starts nothing itself: `System`
/// does the launching, because only it has the language hosts.
#[derive(Debug, Clone, Default)]
pub struct ServiceManager {
    entries: BTreeMap<String, Entry>,
}

impl ServiceManager {
    pub fn new(disabled: &[String]) -> Self {
        let mut entries = BTreeMap::new();
        for id in disabled {
            entries.insert(id.clone(), Entry { disabled: true, ..Entry::default() });
        }
        Self { entries }
    }

    fn entry(&mut self, id: &str) -> &mut Entry {
        self.entries.entry(id.to_owned()).or_default()
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        !self.entries.get(id).is_some_and(|e| e.disabled)
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) {
        self.entry(id).disabled = !enabled;
    }

    /// Ids that are currently disabled, for writing back to `system.toml`.
    pub fn disabled(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|(_, e)| e.disabled)
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn state(&self, id: &str) -> ServiceState {
        self.entries.get(id).map(|e| e.state).unwrap_or(ServiceState::Stopped)
    }

    pub fn mark_running(&mut self, id: &str) {
        let e = self.entry(id);
        e.state = ServiceState::Running;
        e.last_error.clear();
    }

    /// Note that a stop was asked for, so the restart policy does not undo it.
    pub fn request_stop(&mut self, id: &str) {
        self.entry(id).manual_stop = true;
    }

    /// Record that a service stopped. Returns true when it should be started again.
    pub fn mark_stopped(&mut self, id: &str, crashed: bool, policy: RestartPolicy, error: &str) -> bool {
        let e = self.entry(id);
        e.last_error = error.to_owned();

        if std::mem::take(&mut e.manual_stop) {
            e.state = ServiceState::Stopped;
            return false;
        }

        if !policy.should_restart(crashed) || e.disabled {
            e.state = if crashed { ServiceState::Failed } else { ServiceState::Stopped };
            return false;
        }
        if e.restarts >= MAX_RESTARTS {
            e.state = ServiceState::Failed;
            e.last_error = format!("{error} (gave up after {MAX_RESTARTS} restarts)");
            return false;
        }
        e.restarts += 1;
        e.state = ServiceState::Stopped;
        true
    }

    /// Forget a service's restart history, so a manual start gets a full budget again.
    pub fn reset_restarts(&mut self, id: &str) {
        let e = self.entry(id);
        e.restarts = 0;
        e.manual_stop = false;
    }

    pub fn status(&self, registry: &Registry) -> Vec<ServiceStatus> {
        let mut out: Vec<ServiceStatus> = registry
            .iter()
            .filter_map(|p| {
                let service = p.manifest.service.as_ref()?;
                let id = p.manifest.id();
                let entry = self.entries.get(id);
                Some(ServiceStatus {
                    package_id: id.to_owned(),
                    description: if service.description.is_empty() {
                        p.manifest.package.description.clone()
                    } else {
                        service.description.clone()
                    },
                    state: entry.map(|e| e.state).unwrap_or(ServiceState::Stopped),
                    enabled: !entry.is_some_and(|e| e.disabled),
                    restart: service.restart,
                    restarts: entry.map(|e| e.restarts).unwrap_or(0),
                    last_error: entry.map(|e| e.last_error.clone()).unwrap_or_default(),
                })
            })
            .collect();
        out.sort_by(|a, b| a.package_id.cmp(&b.package_id));
        out
    }
}

/// The order services should be started in, honouring every `after` declaration.
///
/// A cycle cannot be ordered, so the packages in it are appended in id order and named
/// in the returned warning: refusing to boot because two wallpapers each claim to come
/// after the other would be a worse failure than starting them in an arbitrary order.
pub fn boot_order(registry: &Registry, disabled: &dyn Fn(&str) -> bool) -> (Vec<String>, Vec<String>) {
    let mut services: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for package in registry.iter() {
        let Some(service) = package.manifest.service.as_ref() else { continue };
        if !service.autostart || disabled(package.manifest.id()) {
            continue;
        }
        services.insert(package.manifest.id().to_owned(), service.after.clone());
    }
    order_dependencies(services)
}

/// The ordering itself, over a plain `id -> after` map so it can be tested without
/// building a registry on disk.
fn order_dependencies(services: BTreeMap<String, Vec<String>>) -> (Vec<String>, Vec<String>) {
    let mut ordered: Vec<String> = Vec::new();
    let mut placed: BTreeSet<String> = BTreeSet::new();
    let mut warnings = Vec::new();

    // Repeatedly take everything whose dependencies are already placed. Dependencies on
    // packages that are not autostarting services are ignored rather than treated as
    // unsatisfiable -- "after the shell" should not stop a service when the shell is
    // started by a different mechanism.
    loop {
        let ready: Vec<String> = services
            .iter()
            .filter(|(id, _)| !placed.contains(*id))
            .filter(|(_, after)| {
                after.iter().all(|dep| !services.contains_key(dep) || placed.contains(dep))
            })
            .map(|(id, _)| id.clone())
            .collect();

        if ready.is_empty() {
            break;
        }
        for id in ready {
            placed.insert(id.clone());
            ordered.push(id);
        }
    }

    let stuck: Vec<String> =
        services.keys().filter(|id| !placed.contains(*id)).cloned().collect();
    if !stuck.is_empty() {
        warnings.push(format!(
            "service `after` cycle between {}; starting them in id order",
            stuck.join(", ")
        ));
        ordered.extend(stuck);
    }

    (ordered, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_policies_decide_what_comes_back() {
        assert!(!RestartPolicy::Never.should_restart(true));
        assert!(RestartPolicy::OnFailure.should_restart(true));
        assert!(!RestartPolicy::OnFailure.should_restart(false));
        assert!(RestartPolicy::Always.should_restart(false));
    }

    #[test]
    fn a_crash_loop_gives_up_instead_of_spinning() {
        let mut m = ServiceManager::default();
        for i in 0..MAX_RESTARTS {
            assert!(
                m.mark_stopped("flaky", true, RestartPolicy::Always, "boom"),
                "restart {i} should be allowed"
            );
        }
        assert!(!m.mark_stopped("flaky", true, RestartPolicy::Always, "boom"));
        assert_eq!(m.state("flaky"), ServiceState::Failed);
        assert!(m.entries["flaky"].last_error.contains("gave up"));
    }

    #[test]
    fn a_clean_exit_under_on_failure_stays_stopped() {
        let mut m = ServiceManager::default();
        assert!(!m.mark_stopped("tidy", false, RestartPolicy::OnFailure, ""));
        assert_eq!(m.state("tidy"), ServiceState::Stopped);
    }

    #[test]
    fn a_requested_stop_is_not_undone_by_the_restart_policy() {
        let mut m = ServiceManager::default();
        m.request_stop("wallpaper");
        assert!(!m.mark_stopped("wallpaper", false, RestartPolicy::Always, ""));
        assert_eq!(m.state("wallpaper"), ServiceState::Stopped);
        // ...and only that one stop: a later crash still restarts.
        assert!(m.mark_stopped("wallpaper", true, RestartPolicy::Always, "boom"));
    }

    #[test]
    fn a_disabled_service_is_never_restarted() {
        let mut m = ServiceManager::default();
        m.set_enabled("wallpaper", false);
        assert!(!m.mark_stopped("wallpaper", true, RestartPolicy::Always, "boom"));
        assert!(!m.is_enabled("wallpaper"));
        assert_eq!(m.disabled(), vec!["wallpaper".to_string()]);
    }

    fn map(pairs: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        pairs
            .iter()
            .map(|(id, after)| {
                (id.to_string(), after.iter().map(|s| s.to_string()).collect())
            })
            .collect()
    }

    #[test]
    fn dependencies_come_before_the_services_that_declare_them() {
        let (order, warnings) =
            order_dependencies(map(&[("wallpaper", &["shell"]), ("shell", &[]), ("clock", &["wallpaper"])]));
        assert!(warnings.is_empty());
        let at = |id: &str| order.iter().position(|o| o == id).unwrap();
        assert!(at("shell") < at("wallpaper"));
        assert!(at("wallpaper") < at("clock"));
    }

    #[test]
    fn an_after_naming_something_that_is_not_a_service_is_ignored() {
        let (order, warnings) = order_dependencies(map(&[("wallpaper", &["not-a-service"])]));
        assert!(warnings.is_empty());
        assert_eq!(order, vec!["wallpaper".to_string()]);
    }

    #[test]
    fn a_cycle_still_boots_and_says_so() {
        let (order, warnings) = order_dependencies(map(&[("a", &["b"]), ("b", &["a"]), ("c", &[])]));
        assert_eq!(order.len(), 3, "nothing may be dropped because of a cycle");
        assert_eq!(order[0], "c", "the service outside the cycle still goes first");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("cycle"));
    }

    #[test]
    fn starting_by_hand_restores_the_restart_budget() {
        let mut m = ServiceManager::default();
        m.mark_stopped("s", true, RestartPolicy::Always, "boom");
        m.reset_restarts("s");
        m.mark_running("s");
        assert_eq!(m.state("s"), ServiceState::Running);
        assert_eq!(m.entries["s"].restarts, 0);
    }
}
