//! Silent Windows toast (the sound is chime.rs) when a chat finishes replying.
use std::{os::windows::process::CommandExt, process::Command};

use windows::{
    core::HSTRING,
    Data::Xml::Dom::XmlDocument,
    UI::Notifications::{ToastNotification, ToastNotificationManager},
};

const APP_ID: &str = "GeminiHub";

/// Runs in each chat pane. Gemini shows a "Stop response" button while it
/// writes; when that stays gone for a moment, the turn is over.
pub const WATCH: &str = r#"(() => {
  if (location.origin !== 'https://gemini.google.com') return;
  let busy = false, timer = 0;
  const writing = () => [...document.querySelectorAll('button[aria-label]')]
    .some(b => /^stop (response|generating|task)/i.test(b.getAttribute('aria-label')));
  const check = () => {
    if (writing()) { busy = true; clearTimeout(timer); timer = 0; }
    else if (busy && !timer) timer = setTimeout(() => {
      timer = 0;
      if (!writing()) { busy = false; window.ipc.postMessage('done'); }
    }, 1500);
  };
  new MutationObserver(check).observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ['aria-label'] });
})();"#;

/// Gives the toasts this app's name. Safe to repeat on every launch.
pub fn register() {
    let key = format!(r"HKCU\Software\Classes\AppUserModelId\{APP_ID}");
    let _ = Command::new("reg.exe")
        .args(["add", &key, "/v", "DisplayName", "/d", "Gemini hub", "/f"])
        .creation_flags(0x0800_0000) // no console window
        .status();
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn toast(title: &str, body: &str) -> windows::core::Result<()> {
    let xml = XmlDocument::new()?;
    xml.LoadXml(&HSTRING::from(format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual><audio silent=\"true\"/></toast>",
        escape(title),
        escape(body)
    )))?;
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Show(&toast)
}
