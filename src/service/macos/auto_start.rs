//! The main app is the login item. Launch Services resolves its installed bundle.

use std::{cell::Cell, path::Path};

use anyhow::{Result, anyhow, ensure};
use objc2::{available, rc::Retained};
use objc2_core_services::{
    kAEOpenApplication, keyAELaunchedAsLogInItem, keyAEPropData,
};
use objc2_foundation::NSAppleEventManager;
use objc2_service_management::{SMAppService, SMAppServiceStatus};

pub(crate) fn available() -> bool {
    available!(macos = 13.0) && crate::in_app_bundle()
}

fn main_service() -> Option<Retained<SMAppService>> {
    // SAFETY: This class is accessed only in a main app bundle on macOS 13+.
    available().then(|| unsafe { SMAppService::mainAppService() })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoginItemStatus {
    Unregistered,
    Enabled,
    RequiresApproval,
}

fn registration(service: &SMAppService) -> LoginItemStatus {
    // SAFETY: main_service checked API availability.
    match unsafe { service.status() } {
        SMAppServiceStatus::Enabled => LoginItemStatus::Enabled,
        SMAppServiceStatus::RequiresApproval => {
            LoginItemStatus::RequiresApproval
        }
        _ => LoginItemStatus::Unregistered,
    }
}

pub(crate) fn status() -> LoginItemStatus {
    main_service().map_or(LoginItemStatus::Unregistered, |service| {
        registration(&service)
    })
}

pub fn configure(enabled: bool, _exe: &Path) -> Result<()> {
    let Some(service) = main_service() else {
        ensure!(!enabled, "登录时启动需要在 macOS 13 或更高版本中运行 .app");
        return Ok(());
    };
    let registered = || registration(&service) != LoginItemStatus::Unregistered;
    if registered() == enabled {
        return Ok(());
    }
    // SAFETY: The service belongs to this process's main bundle.
    let result = unsafe {
        if enabled {
            service.registerAndReturnError()
        } else {
            service.unregisterAndReturnError()
        }
    };
    // System Settings may update the item concurrently. A registration that
    // needs approval is still removable from the app's preferences.
    if let Err(error) = result
        && registered() != enabled
    {
        return Err(anyhow!("{error}"));
    }
    Ok(())
}

thread_local! {
    static LOGIN_LAUNCH: Cell<bool> = const { Cell::new(false) };
}

// Winit delivers its first resumed event inside applicationDidFinishLaunching:.
// The open-application Apple event is available only during that callback.
pub(crate) fn capture_launch_event() {
    let login = NSAppleEventManager::sharedAppleEventManager()
        .currentAppleEvent()
        .filter(|event| event.eventID() == kAEOpenApplication)
        .and_then(|event| event.paramDescriptorForKeyword(keyAEPropData))
        .is_some_and(|reason| {
            reason.enumCodeValue() == keyAELaunchedAsLogInItem
        });
    LOGIN_LAUNCH.set(login);
}

pub(crate) fn launched_at_login() -> bool {
    LOGIN_LAUNCH.get()
}
