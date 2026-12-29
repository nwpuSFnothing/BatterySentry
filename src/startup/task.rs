//! Native Task Scheduler 2.0, with the current interactive token and no password.
use super::ARGUMENT;
use std::{io, path::Path};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, VARIANT_FALSE, VARIANT_TRUE},
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            TaskScheduler::*,
            Variant::VARIANT,
        },
    },
    core::{BSTR, Interface},
};

const SOURCE: &str = "BatterySentry/LaunchAtSignIn";
const DELAY: &str = "PT5S";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TaskStatus {
    Missing,
    Current { enabled: bool },
    OtherInstall,
}

pub(super) struct Scheduler {
    service: ITaskService,
    root: ITaskFolder,
    name: BSTR,
    account: String,
}

impl Scheduler {
    pub(super) fn connect() -> io::Result<Self> {
        // SAFETY: the caller keeps COM initialized for this local, same-thread session.
        unsafe {
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let empty = VARIANT::default();
            service.Connect(&empty, &empty, &empty, &empty)?;
            let root = service.GetFolder(&BSTR::from("\\"))?;
            let user = service.ConnectedUser()?.to_string();
            let domain = service.ConnectedDomain()?.to_string();
            if user.is_empty() {
                return Err(io::Error::other("Cannot identify current Windows account"));
            }
            let account = if domain.is_empty() {
                user
            } else {
                format!(r"{domain}\{user}")
            };
            let name = BSTR::from(format!(
                "BatterySentry_AutoStart_{}",
                account.replace('\\', "_")
            ));
            Ok(Self {
                service,
                root,
                name,
                account,
            })
        }
    }

    /// Distinguish a recognized older installation from an unrelated task with the same name.
    pub(super) fn status(&self, exe: &Path) -> io::Result<TaskStatus> {
        // SAFETY: the session and task are live in this apartment. COM getters
        // return owned interfaces and write into initialized local values.
        unsafe {
            let task = match self.root.GetTask(&self.name) {
                Ok(task) => task,
                Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => {
                    return Ok(TaskStatus::Missing);
                }
                Err(e) => return Err(e.into()),
            };
            let def = task.Definition()?;
            let mut source = BSTR::new();
            def.RegistrationInfo()?.Source(&mut source)?;
            let actions = def.Actions()?;
            let triggers = def.Triggers()?;
            let (mut action_count, mut trigger_count) = (0, 0);
            actions.Count(&mut action_count)?;
            triggers.Count(&mut trigger_count)?;
            if source != SOURCE || action_count != 1 || trigger_count != 1 {
                return Err(self.conflict());
            }
            let action: IExecAction = actions.get_Item(1)?.cast()?;
            let trigger: ILogonTrigger = triggers.get_Item(1)?.cast()?;
            let (mut path, mut args, mut enabled) = (BSTR::new(), BSTR::new(), VARIANT_FALSE);
            action.Path(&mut path)?;
            action.Arguments(&mut args)?;
            trigger.Enabled(&mut enabled)?;
            if args != ARGUMENT {
                return Err(self.conflict());
            }
            let target = path.to_string();
            let target = Path::new(&target);
            if target == exe {
                return Ok(TaskStatus::Current {
                    enabled: task.Enabled()?.as_bool() && enabled.as_bool(),
                });
            }
            // A moved or deleted copy still owns its old task. Do not follow
            // the target on disk or accept an arbitrary executable name.
            let mut user = BSTR::new();
            let mut logon = TASK_LOGON_NONE;
            trigger.UserId(&mut user)?;
            def.Principal()?.LogonType(&mut logon)?;
            if target.is_absolute()
                && target
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case("BatterySentry.exe"))
                && user.to_string().eq_ignore_ascii_case(&self.account)
                && logon == TASK_LOGON_INTERACTIVE_TOKEN
            {
                return Ok(TaskStatus::OtherInstall);
            }
            Err(self.conflict())
        }
    }

    fn conflict(&self) -> io::Error {
        io::Error::other(format!(
            "Task {} is not a recognized BatterySentry sign-in task. Check Task Scheduler.",
            self.name
        ))
    }

    fn definition(&self, exe: &Path) -> io::Result<ITaskDefinition> {
        let path = exe
            .to_str()
            .ok_or_else(|| io::Error::other("Invalid executable path"))?;
        let folder = exe
            .parent()
            .and_then(Path::to_str)
            .ok_or_else(|| io::Error::other("Missing executable directory"))?;
        let user = BSTR::from(&self.account);
        // SAFETY: all interfaces are owned on the initialized thread. Actions
        // use separate path/argument properties, never a shell command line.
        unsafe {
            let def = self.service.NewTask(0)?;
            let info = def.RegistrationInfo()?;
            info.SetSource(&BSTR::from(SOURCE))?;
            info.SetDescription(&BSTR::from(
                "Start BatterySentry in the background five seconds after sign-in.",
            ))?;
            let principal = def.Principal()?;
            principal.SetUserId(&user)?;
            principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
            principal.SetRunLevel(TASK_RUNLEVEL_LUA)?;
            let trigger: ILogonTrigger = def.Triggers()?.Create(TASK_TRIGGER_LOGON)?.cast()?;
            trigger.SetUserId(&user)?;
            trigger.SetDelay(&BSTR::from(DELAY))?;
            trigger.SetEnabled(VARIANT_TRUE)?;
            let settings = def.Settings()?;
            settings.SetEnabled(VARIANT_TRUE)?;
            settings.SetMultipleInstances(TASK_INSTANCES_IGNORE_NEW)?;
            settings.SetDisallowStartIfOnBatteries(VARIANT_FALSE)?;
            settings.SetStopIfGoingOnBatteries(VARIANT_FALSE)?;
            settings.SetRunOnlyIfIdle(VARIANT_FALSE)?;
            settings.SetRunOnlyIfNetworkAvailable(VARIANT_FALSE)?;
            settings.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;
            let action: IExecAction = def.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
            action.SetPath(&BSTR::from(path))?;
            action.SetArguments(&BSTR::from(ARGUMENT))?;
            action.SetWorkingDirectory(&BSTR::from(folder))?;
            Ok(def)
        }
    }

    pub(super) fn register(&self, exe: &Path, previous: TaskStatus) -> io::Result<()> {
        let def = self.definition(exe)?;
        let empty = VARIANT::default();
        let mode = if previous == TaskStatus::Missing {
            TASK_CREATE
        } else {
            TASK_UPDATE
        };
        // SAFETY: definition and account belong to this session; empty password
        // and security descriptor use the logged-in user's interactive token.
        unsafe {
            self.root.RegisterTaskDefinition(
                &self.name,
                &def,
                mode.0,
                &VARIANT::from(self.account.as_str()),
                &empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &empty,
            )?;
        }
        Ok(())
    }

    pub(super) fn remove(&self, exe: &Path) -> io::Result<()> {
        if matches!(self.status(exe)?, TaskStatus::Current { .. }) {
            // SAFETY: validated our own task, not a similarly named foreign action.
            unsafe {
                self.root.DeleteTask(&self.name, 0)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::startup::Com;

    #[test]
    fn task_definition_is_interactive_delayed_and_battery_friendly() -> io::Result<()> {
        let _com = Com::init()?;
        let scheduler = Scheduler::connect()?;
        let exe = Path::new(r"C:\Portable Apps\外设\BatterySentry.exe");
        let def = scheduler.definition(exe)?;
        // SAFETY: only inspect an in-memory definition in this test apartment.
        unsafe {
            let action: IExecAction = def.Actions()?.get_Item(1)?.cast()?;
            let trigger: ILogonTrigger = def.Triggers()?.get_Item(1)?.cast()?;
            let mut text = BSTR::new();
            action.Path(&mut text)?;
            assert_eq!(Path::new(&text.to_string()), exe);
            let mut args = BSTR::new();
            action.Arguments(&mut args)?;
            assert_eq!(args, ARGUMENT);
            let mut user = BSTR::new();
            trigger.UserId(&mut user)?;
            assert_eq!(user.to_string(), scheduler.account);
            let mut delay = BSTR::new();
            trigger.Delay(&mut delay)?;
            assert_eq!(delay, "PT5S");
            let mut logon = TASK_LOGON_NONE;
            let mut level = TASK_RUNLEVEL_HIGHEST;
            def.Principal()?.LogonType(&mut logon)?;
            def.Principal()?.RunLevel(&mut level)?;
            assert_eq!(logon, TASK_LOGON_INTERACTIVE_TOKEN);
            assert_eq!(level, TASK_RUNLEVEL_LUA);
            let settings = def.Settings()?;
            let mut flag = VARIANT_TRUE;
            settings.StopIfGoingOnBatteries(&mut flag)?;
            assert!(!flag.as_bool());
            settings.DisallowStartIfOnBatteries(&mut flag)?;
            assert!(!flag.as_bool());
            let mut limit = BSTR::new();
            settings.ExecutionTimeLimit(&mut limit)?;
            assert_eq!(limit, "PT0S");
        }
        Ok(())
    }

    #[test]
    #[ignore = "registers and removes a temporary current-user task"]
    fn task_round_trip() -> io::Result<()> {
        let _com = Com::init()?;
        let mut scheduler = Scheduler::connect()?;
        scheduler.name = BSTR::from(format!("BatterySentry_Test_{}", std::process::id()));
        let exe = std::env::current_exe()?;
        // Register a recognized older copy whose target does not need to exist.
        let old = std::env::temp_dir()
            .join(format!("BatterySentry_Old_{}", std::process::id()))
            .join("BatterySentry.exe");
        assert_eq!(scheduler.status(&exe)?, TaskStatus::Missing);
        scheduler.register(&old, TaskStatus::Missing)?;
        struct Cleanup<'a>(&'a Scheduler);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                // SAFETY: the fixture successfully created this process-specific task.
                unsafe {
                    let _ = self.0.root.DeleteTask(&self.0.name, 0);
                }
            }
        }
        let _cleanup = Cleanup(&scheduler);
        let active = TaskStatus::Current { enabled: true };
        assert_eq!(scheduler.status(&old)?, active);
        assert_eq!(scheduler.status(&exe)?, TaskStatus::OtherInstall);
        scheduler.remove(&exe)?;
        assert_eq!(
            scheduler.status(&old)?,
            active,
            "do not remove another install's task"
        );
        let link = old.with_extension("lnk");
        super::super::enable(&scheduler, &exe, &link, TaskStatus::OtherInstall)?;
        assert_eq!(scheduler.status(&exe)?, active);
        // The test executable's filename is not the product filename, so it
        // cannot be taken over from a different path.
        assert!(scheduler.status(&old).is_err());
        assert!(scheduler.remove(&old).is_err());
        // SAFETY: only modify the task just created in this test apartment.
        unsafe {
            scheduler
                .root
                .GetTask(&scheduler.name)?
                .SetEnabled(VARIANT_FALSE)?;
        }
        let disabled = TaskStatus::Current { enabled: false };
        assert_eq!(scheduler.status(&exe)?, disabled);
        scheduler.register(&exe, disabled)?;
        assert_eq!(scheduler.status(&exe)?, active);
        scheduler.remove(&exe)?;
        assert_eq!(scheduler.status(&exe)?, TaskStatus::Missing);
        Ok(())
    }
}
