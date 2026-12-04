use super::{ConfigDraft, SystemPreferencesDraft};
use crate::preferences::{
    Config,
    config::{
        CloseBehavior, DrComAuthentication, DrComConfig, DrComDeviceType,
        ReconnectConfig,
    },
    system::SystemChanges,
};

impl From<Config> for ConfigDraft {
    fn from(config: Config) -> Self {
        Self {
            close_to_tray: config.close_behavior == CloseBehavior::HideToTray,
            reconnect_interval_seconds: config.reconnect.interval.into(),
            trigger_network_events: config.reconnect.network_events,
            trigger_power_events: config.reconnect.power_events,
            drcom_enhanced_security: config.drcom.enhanced_security,
            drcom_seamless_auth: config.drcom.authentication
                == DrComAuthentication::Seamless,
            drcom_report_mobile: config.drcom.device_type
                == DrComDeviceType::Mobile,
        }
    }
}

impl TryFrom<ConfigDraft> for Config {
    type Error = std::io::Error;

    fn try_from(draft: ConfigDraft) -> Result<Self, Self::Error> {
        Ok(Self {
            drcom: DrComConfig {
                enhanced_security: draft.drcom_enhanced_security,
                device_type: if draft.drcom_report_mobile {
                    DrComDeviceType::Mobile
                } else {
                    DrComDeviceType::NonMobile
                },
                authentication: if draft.drcom_seamless_auth {
                    DrComAuthentication::Seamless
                } else {
                    DrComAuthentication::Standard
                },
            },
            close_behavior: if draft.close_to_tray {
                CloseBehavior::HideToTray
            } else {
                CloseBehavior::Quit
            },
            reconnect: ReconnectConfig {
                interval: draft.reconnect_interval_seconds.try_into()?,
                network_events: draft.trigger_network_events,
                power_events: draft.trigger_power_events,
            },
        })
    }
}

impl From<SystemPreferencesDraft> for SystemChanges {
    fn from(draft: SystemPreferencesDraft) -> Self {
        Self {
            auto_start: draft
                .auto_start_edited
                .then_some(draft.auto_start_enabled),
            captive_portal_disabled: draft
                .captive_portal_edited
                .then_some(draft.captive_portal_disabled),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_draft_round_trips_config_and_rejects_an_invalid_interval() {
        let draft = ConfigDraft {
            close_to_tray: false,
            reconnect_interval_seconds: 0,
            trigger_network_events: false,
            trigger_power_events: true,
            drcom_enhanced_security: false,
            drcom_seamless_auth: true,
            drcom_report_mobile: true,
        };
        let config = Config::try_from(draft.clone()).unwrap();
        assert_eq!(config.close_behavior, CloseBehavior::Quit);
        assert_eq!(config.drcom.device_type, DrComDeviceType::Mobile);
        assert_eq!(config.drcom.authentication, DrComAuthentication::Seamless);
        assert_eq!(config.reconnect.interval.duration(), None);
        assert_eq!(ConfigDraft::from(config), draft);
        assert!(
            Config::try_from(ConfigDraft {
                reconnect_interval_seconds: -1,
                ..draft
            })
            .is_err()
        );
    }
}
