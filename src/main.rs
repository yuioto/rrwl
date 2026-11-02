use anyhow::{Result, ensure};
use std::path::PathBuf;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    ensure!(
        args.next().as_deref() == Some("serve"),
        "usage: rrwl serve [WIDTH HEIGHT]"
    );
    let runtime = PathBuf::from(
        std::env::var_os("XDG_RUNTIME_DIR")
            .ok_or_else(|| anyhow::anyhow!("XDG_RUNTIME_DIR must be set"))?,
    );
    let width = args.next().map(|s| s.parse()).transpose()?.unwrap_or(1280);
    let height = args.next().map(|s| s.parse()).transpose()?.unwrap_or(720);
    ensure!(args.next().is_none(), "unexpected argument");
    rrwl::compositor::run(&runtime, &runtime.join("rrwl/control.sock"), width, height)
}
