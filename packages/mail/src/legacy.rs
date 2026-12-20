//! Reading what earlier builds wrote under another name. The public source has none, so every
//! answer is "no older spelling".

/// The older spelling of a name, if any.
pub fn alt(_name: &str) -> Option<String> {
    None
}

/// The keychain service used by earlier builds, if any.
pub fn keychain_service() -> Option<&'static str> {
    None
}

/// The app identifier (data folder name) used by earlier builds, if any.
pub fn app_id() -> Option<&'static str> {
    None
}

/// Key label for message files stored by earlier builds, if any.
pub fn eml_label() -> Option<&'static [u8]> {
    None
}
