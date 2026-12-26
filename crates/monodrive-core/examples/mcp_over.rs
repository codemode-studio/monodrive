//! The Rust MCP server over a made-up home, on stdin and stdout. The Blood
//! desktop's tests send it the same requests as Blood's server and compare
//! what the two say (`app/mcp_parity_tests.blood`).
//!
//! `mcp_over <setup.json> core|all`, or `owner` for the operation owner the
//! servers over that home share, which goes when the last one does.

use monodrive_core::mcp::{Profile, Server};
use monodrive_core::ops;
use monodrive_core::places::Store;
use monodrive_core::volumes::Volume;
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize)]
struct Setup {
    home: PathBuf,
    root: PathBuf,
    state: PathBuf,
    settings: PathBuf,
    trash: PathBuf,
    store: Store,
    volumes: Vec<Volume>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [setup, profile] = args.as_slice() else {
        return Err("usage: mcp_over <setup.json> core|all|owner".into());
    };
    let setup: Setup = serde_json::from_slice(&std::fs::read(setup)?)?;
    let paths = ops::Paths {
        state: setup.state,
        settings: setup.settings.clone(),
        trash: setup.trash,
    };
    if profile == "owner" {
        let owner = ops::Owner::bind(paths)?;
        println!("ready");
        return Ok(owner.serve()?);
    }
    let profile = Profile::parse(profile).ok_or("the profile is core or all")?;
    Server::new(ops::Client::new(paths, None), setup.store, profile)
        .following_settings(setup.settings)
        .over(setup.home, setup.root, setup.volumes)
        .serve(std::io::stdin().lock(), std::io::stdout().lock())?;
    Ok(())
}
