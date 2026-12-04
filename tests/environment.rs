//! Real process-environment tests without mutating the parent test environment.

use std::{env, process::Command};

use talos::{Application, BotToken, Error};

const CASE: &str = "TALOS_TEST_ENV_CASE";
const ID: &str = "DISCORD_APPLICATION_ID";
const KEY: &str = "DISCORD_PUBLIC_KEY";
const TOKEN: &str = "DISCORD_BOT_TOKEN";
const FIXTURE_TOKEN: &str = "fixture.not-a-real-token";

#[test]
fn environment_loading_is_isolated() {
    if let Ok(case) = env::var(CASE) {
        check_case(&case);
        return;
    }

    for case in [
        "valid",
        "minimal",
        "missing-id",
        "invalid-id",
        "invalid-key",
        "invalid-token",
        "empty-key",
        "empty-token",
        "nonunicode-id",
        "nonunicode-key",
        "nonunicode-token",
    ] {
        let mut child = Command::new(env::current_exe().unwrap());
        child.env_clear().env(CASE, case).args([
            "--exact",
            "environment_loading_is_isolated",
            "--nocapture",
        ]);

        if case != "missing-id" {
            child.env(ID, "42");
        }
        match case {
            "valid" => {
                child.env(KEY, "ab".repeat(32)).env(TOKEN, FIXTURE_TOKEN);
            }
            "invalid-id" => {
                child.env(ID, "0");
            }
            "invalid-key" => {
                child.env(KEY, "not-a-key");
            }
            "invalid-token" => {
                child.env(TOKEN, "fixture secret");
            }
            "empty-key" => {
                child.env(KEY, "");
            }
            "empty-token" => {
                child.env(TOKEN, "");
            }
            "nonunicode-id" | "nonunicode-key" | "nonunicode-token" => {
                let name = match case {
                    "nonunicode-id" => ID,
                    "nonunicode-key" => KEY,
                    _ => TOKEN,
                };
                #[cfg(unix)]
                {
                    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
                    child.env(name, OsString::from_vec(vec![0xff]));
                }
                #[cfg(windows)]
                {
                    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
                    child.env(name, OsString::from_wide(&[0xd800]));
                }
                #[cfg(not(any(unix, windows)))]
                {
                    let _ = name;
                    continue;
                }
            }
            _ => {}
        }

        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "environment case {case} failed: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn check_case(case: &str) {
    match case {
        "valid" => {
            let app = Application::from_env().unwrap();
            assert_eq!(app.id().get(), 42);
            assert_eq!(
                app.interaction_public_key().unwrap().as_bytes(),
                &[0xab; 32]
            );
            let token = BotToken::from_env().unwrap();
            assert_eq!(token.expose_secret(), FIXTURE_TOKEN);
            assert_eq!(format!("{token:?}"), "BotToken([REDACTED])");
        }
        "minimal" => {
            let app = Application::from_env().unwrap();
            assert_eq!(app.id().get(), 42);
            assert!(app.interaction_public_key().is_none());
            assert_eq!(
                BotToken::from_env().unwrap_err(),
                Error::MissingEnvironmentVariable(TOKEN)
            );
        }
        "missing-id" => assert_eq!(
            Application::from_env().unwrap_err(),
            Error::MissingEnvironmentVariable(ID)
        ),
        "invalid-id" => assert_eq!(
            Application::from_env().unwrap_err(),
            Error::InvalidSnowflake
        ),
        "invalid-key" | "empty-key" => assert_eq!(
            Application::from_env().unwrap_err(),
            Error::InvalidPublicKey
        ),
        "invalid-token" | "empty-token" => {
            assert_eq!(BotToken::from_env().unwrap_err(), Error::InvalidBotToken);
        }
        "nonunicode-id" => assert_eq!(
            Application::from_env().unwrap_err(),
            Error::InvalidEnvironmentEncoding(ID)
        ),
        "nonunicode-key" => assert_eq!(
            Application::from_env().unwrap_err(),
            Error::InvalidEnvironmentEncoding(KEY)
        ),
        "nonunicode-token" => assert_eq!(
            BotToken::from_env().unwrap_err(),
            Error::InvalidEnvironmentEncoding(TOKEN)
        ),
        _ => panic!("unknown test case: {case}"),
    }
}
