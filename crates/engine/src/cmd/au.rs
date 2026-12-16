//! Audio Unit discovery (`engine.au_plugins`). Hosting itself lives in `soundcraft-au-host`; the
//! scan is empty off macOS.
use super::{CommandSpec, always};

use crate::cmd;
use serde_json::{Value, json};

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        query "engine.au_plugins",
        "List Audio Unit Plugins",
        [],
        None,
        "{rescan?: bool} → [{id: \"au:<type>:<subtype>:<manufacturer>\", name, vendor, version, \
         component_type, subtype, manufacturer, category, is_instrument}]",
        always,
        |_, p| {
            let list = if p.get("rescan").and_then(Value::as_bool).unwrap_or(false) {
                soundcraft_au_host::rescan()
            } else {
                soundcraft_au_host::scan()
            };
            Ok(json!(list))
        }
    )]
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;

    #[test]
    fn au_plugins_query_returns_a_list() {
        let mut e = Engine::default();
        assert!(e.execute("engine.au_plugins", &json!({})).unwrap().is_array());
        assert!(e.execute("engine.au_plugins", &json!({"rescan": true})).unwrap().is_array());
    }
}
