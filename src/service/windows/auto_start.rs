//! Task Scheduler logon task for the current user.

use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        Foundation::{
            E_INVALIDARG, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
            RPC_E_CHANGED_MODE,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance,
                CoInitializeEx, CoUninitialize,
            },
            TaskScheduler::{
                IExecAction, ILogonTrigger, IRegisteredTask, ITaskFolder,
                ITaskService, TASK_ACTION_EXEC, TASK_CREATE,
                TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
                TASK_RUNLEVEL_LUA, TASK_TRIGGER_LOGON, TaskScheduler,
            },
            Variant::VARIANT,
        },
    },
    core::{BSTR, Error, HRESULT, Interface, Result},
};

use crate::AUTOSTART_TASK_NAME;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutostartStatus {
    pub enabled: bool,
    /// The executable path stored in the task, without normalization or
    /// environment-variable expansion.
    pub exe_path: PathBuf,
}

/// Apply the login-start choice using the task's current state.
pub fn configure(enabled: bool, exe: &Path) -> Result<()> {
    let scheduler = Scheduler::connect()?;
    let Some(task) = scheduler.task()? else {
        return if enabled {
            scheduler.register(exe, TASK_CREATE.0)
        } else {
            Ok(())
        };
    };
    if enabled && task_executable(&task)? != exe {
        return scheduler.register(exe, TASK_CREATE_OR_UPDATE.0);
    }
    // SAFETY: The task is used on the same COM thread as the scheduler.
    unsafe {
        if task.Enabled()?.as_bool() != enabled {
            task.SetEnabled(enabled.into())?;
        }
    }
    Ok(())
}

/// Read the task's enabled flag and configured executable path. Only a missing
/// task returns `None`; access errors and tasks without exactly one executable
/// action return an error. Other settings, such as arguments, are not
/// validated.
pub fn status() -> Result<Option<AutostartStatus>> {
    let scheduler = Scheduler::connect()?;
    let Some(task) = scheduler.task()? else {
        return Ok(None);
    };
    Ok(Some(AutostartStatus {
        // SAFETY: The task is used on the same COM thread as the scheduler.
        enabled: unsafe { task.Enabled()? }.as_bool(),
        exe_path: task_executable(&task)?,
    }))
}

fn task_executable(task: &IRegisteredTask) -> Result<PathBuf> {
    // SAFETY: The task and its actions live on the caller's COM thread.
    unsafe {
        let actions = task.Definition()?.Actions()?;
        let mut count = 0;
        actions.Count(&mut count)?;
        if count != 1 {
            return Err(Error::new(
                E_INVALIDARG,
                "登录启动任务必须有且只有一个可执行操作",
            ));
        }
        let action: IExecAction = actions.get_Item(1)?.cast()?;
        let mut exe = BSTR::new();
        action.Path(&mut exe)?;
        Ok(OsString::from_wide(&exe).into())
    }
}

/// Delete the named task. Already absent is success; running app processes are
/// not terminated.
pub fn delete() -> Result<()> {
    let scheduler = Scheduler::connect()?;
    // SAFETY: COM and the folder remain alive for the entire deletion.
    match unsafe {
        scheduler
            .root
            .DeleteTask(&BSTR::from(AUTOSTART_TASK_NAME), 0)
    } {
        Err(error) if is_missing(&error) => Ok(()),
        result => result,
    }
}

fn path_bstr(path: &Path) -> BSTR {
    BSTR::from_wide(&path.as_os_str().encode_wide().collect::<Vec<_>>())
}

fn is_missing(error: &Error) -> bool {
    error.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0)
        || error.code() == HRESULT::from_win32(ERROR_PATH_NOT_FOUND.0)
}

struct Scheduler {
    service: ITaskService,
    root: ITaskFolder,
    // Fields drop in declaration order: release COM interfaces before the
    // guard.
    _com: ComGuard,
}

impl Scheduler {
    fn task(&self) -> Result<Option<IRegisteredTask>> {
        // SAFETY: The root folder is used on the caller's COM thread.
        match unsafe { self.root.GetTask(&BSTR::from(AUTOSTART_TASK_NAME)) } {
            Ok(task) => Ok(Some(task)),
            Err(error) if is_missing(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn connect() -> Result<Self> {
        // SAFETY: All interfaces and this guard are used on the calling thread.
        unsafe {
            let initialized = CoInitializeEx(None, COINIT_MULTITHREADED);
            if initialized != RPC_E_CHANGED_MODE {
                initialized.ok()?;
            }
            // An existing STA is usable; only successful initialization calls
            // (including S_FALSE) must be balanced with CoUninitialize.
            let com = ComGuard(initialized.is_ok());
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let empty = VARIANT::default();
            service.Connect(&empty, &empty, &empty, &empty)?;
            let root = service.GetFolder(&BSTR::from(r"\"))?;
            Ok(Self {
                service,
                root,
                _com: com,
            })
        }
    }

    fn register(&self, exe: &Path, flags: i32) -> Result<()> {
        if !exe.is_absolute() {
            return Err(Error::new(
                E_INVALIDARG,
                "登录启动程序必须使用绝对路径",
            ));
        }
        // SAFETY: Scheduler and all child interfaces use this COM thread.
        unsafe {
            let domain = self.service.ConnectedDomain()?.to_string();
            let username = self.service.ConnectedUser()?.to_string();
            let user = BSTR::from(if domain.is_empty() {
                username
            } else {
                format!(r"{domain}\{username}")
            });
            let task = self.service.NewTask(0)?;

            let principal = task.Principal()?;
            principal.SetUserId(&user)?;
            principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
            principal.SetRunLevel(TASK_RUNLEVEL_LUA)?;

            // Keep running on battery and beyond the default 72 hours.
            let settings = task.Settings()?;
            settings.SetEnabled(true.into())?;
            settings.SetDisallowStartIfOnBatteries(false.into())?;
            settings.SetStopIfGoingOnBatteries(false.into())?;
            settings.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;

            let trigger: ILogonTrigger =
                task.Triggers()?.Create(TASK_TRIGGER_LOGON)?.cast()?;
            trigger.SetUserId(&user)?;

            let action: IExecAction =
                task.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
            action.SetPath(&path_bstr(exe))?;
            action.SetArguments(&BSTR::from("hidden"))?;
            if let Some(parent) = exe.parent() {
                action.SetWorkingDirectory(&path_bstr(parent))?;
            }

            let empty = VARIANT::default();
            self.root.RegisterTaskDefinition(
                &BSTR::from(AUTOSTART_TASK_NAME),
                &task,
                flags,
                &VARIANT::from(user),
                &empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &empty,
            )?;
        }
        Ok(())
    }
}

struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balances this thread's successful CoInitializeEx call.
            unsafe { CoUninitialize() };
        }
    }
}
