//! `docs/BINDINGS.md`: committed and as `bindings.txt` makes it.

use std::env;
use std::fs;
use std::path::PathBuf;

use moosub_core::bindings_doc::markdown;
use moosub_core::cmd::{Registry, builtin};
use moosub_core::keymap::BUNDLED_BINDINGS;
use moosub_lua::Plugins;

const BLESS: &str = "MOOSUB_BLESS";

#[test]
fn the_key_reference_is_current() {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let _plugins = Plugins::load(None, None, &mut registry);
    let generated = markdown(BUNDLED_BINDINGS, &registry);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/BINDINGS.md");
    if env::var_os(BLESS).is_some() {
        fs::write(&path, &generated).unwrap();
        return;
    }
    let committed = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == generated,
        "{} is stale: run `{BLESS}=1 cargo test -p moosub-lua --test bindings_doc`",
        path.display()
    );
}
