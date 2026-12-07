//! The local client store of the multisig tool.
//!
//! Once the account is deployed the store holds nothing that cannot be rebuilt from the chain: the
//! signer keys live in their own files and every command reloads the account. A store that fell far
//! behind cannot catch up anyway: the node prunes old account states, so replaying weeks of blocks
//! stalls for minutes and then fails with "block pruned". Such a store is set aside and replaced.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use pm_utils_cli::{chain_tip, setup_network_client, Network};

use crate::proposal::MidenClient;

/// A block is about 3 seconds.
pub const BLOCKS_PER_HOUR: u32 = 1_200;

/// How far a store may lag behind the chain before it is rebuilt: a day of blocks.
pub const MAX_STORE_LAG: u32 = 24 * BLOCKS_PER_HOUR;

const STORE_FILE: &str = "store.sqlite3";

/// SQLite keeps a store in up to three files.
const STORE_SUFFIXES: [&str; 3] = ["", "-wal", "-shm"];

/// Opens the client of `dir`, first replacing its store if it is too far behind the chain.
pub async fn open_client(network: Network, dir: &Path) -> Result<MidenClient> {
    std::fs::create_dir_all(dir)?;
    let client = open(network, dir).await?;
    let nonces = client
        .get_account_headers()
        .await?
        .into_iter()
        .map(|(header, _)| header.nonce().as_canonical_u64())
        .collect::<Vec<_>>();
    if nonces.is_empty() {
        return Ok(client);
    }
    let sync_height = client.get_sync_height().await?.as_u32();
    let tip = chain_tip(network).await?.as_u32();
    if !needs_rebuild(sync_height, tip, &nonces) {
        return Ok(client);
    }
    drop(client);
    let aside = set_aside(dir)?;
    eprintln!(
        "local store at block {sync_height}, chain at {tip}: too far behind to catch up, \
         rebuilt from the chain (old store kept as {})",
        aside.display()
    );
    open(network, dir).await
}

/// A store is rebuilt when it lags more than [`MAX_STORE_LAG`] blocks, unless it tracks an account
/// that is not deployed yet (nonce 0): that one exists only here, rebuilt from its spec by `adopt`.
pub fn needs_rebuild(sync_height: u32, tip: u32, nonces: &[u64]) -> bool {
    tip.saturating_sub(sync_height) > MAX_STORE_LAG && nonces.iter().all(|&nonce| nonce > 0)
}

async fn open(network: Network, dir: &Path) -> Result<MidenClient> {
    let keystore = dir.join("keystore").to_string_lossy().into_owned();
    setup_network_client(network, Some(dir.join(STORE_FILE)), Some(keystore)).await
}

/// Renames the store files to `*.stale` (replacing an older stale copy) and returns the main one.
fn set_aside(dir: &Path) -> Result<PathBuf> {
    for suffix in STORE_SUFFIXES {
        let file = dir.join(format!("{STORE_FILE}{suffix}"));
        if file.exists() {
            let stale = dir.join(format!("{STORE_FILE}{suffix}.stale"));
            std::fs::rename(&file, &stale)
                .with_context(|| format!("moving {} aside", file.display()))?;
        }
    }
    Ok(dir.join(format!("{STORE_FILE}.stale")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIP: u32 = 2_000_000;

    #[test]
    fn a_store_close_to_the_chain_is_kept() {
        assert!(!needs_rebuild(TIP - MAX_STORE_LAG, TIP, &[4]));
        assert!(!needs_rebuild(TIP, TIP, &[4]));
    }

    #[test]
    fn a_store_far_behind_is_rebuilt() {
        assert!(needs_rebuild(TIP - MAX_STORE_LAG - 1, TIP, &[4]));
        assert!(needs_rebuild(624_111, 1_554_497, &[4, 1]));
    }

    #[test]
    fn a_store_holding_an_undeployed_account_is_kept() {
        assert!(!needs_rebuild(624_111, 1_554_497, &[0]));
        assert!(!needs_rebuild(624_111, 1_554_497, &[4, 0]));
    }

    #[test]
    fn a_store_ahead_of_the_node_answer_is_kept() {
        assert!(!needs_rebuild(TIP + 5, TIP, &[4]));
    }

    #[test]
    fn set_aside_moves_every_store_file() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("pm-multisig-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        for suffix in ["", "-wal"] {
            std::fs::write(dir.join(format!("{STORE_FILE}{suffix}")), b"x")?;
        }
        let aside = set_aside(&dir)?;
        assert_eq!(aside, dir.join("store.sqlite3.stale"));
        assert!(!dir.join(STORE_FILE).exists());
        assert!(dir.join("store.sqlite3.stale").exists());
        assert!(dir.join("store.sqlite3-wal.stale").exists());
        assert!(!dir.join("store.sqlite3-shm.stale").exists());
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
