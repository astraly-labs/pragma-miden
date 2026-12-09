use std::collections::BTreeMap;
use std::path::Path;

use miden_client::account::AccountId;
use miden_client::rpc::domain::account::{
    AccountFetch, AccountStorageRequirements, StorageMapFetch,
};
use miden_client::transaction::ForeignAccount;
use miden_client::{keystore::FilesystemKeyStore, Client};
use miden_protocol::account::{StorageMapKey, StorageSlotName};
use miden_standards::code_builder::CodeBuilder;

use miden_protocol::vm::AdviceInputs;
use pm_accounts::oracle_v1::{get_oracle_v1_component_library, PairKey};
use pm_types::Entry;
use pm_utils_cli::{get_oracle_id, PRAGMA_ACCOUNTS_STORAGE_FILE};

#[derive(clap::Parser, Debug, Clone)]
#[clap(about = "Gets entry")]
pub struct GetEntryCmd {
    publisher_id: String,
    /// Pair name, e.g. BTC/USD
    pair: String,
}

impl GetEntryCmd {
    /// Retrieves an entry from the publisher account for the specified faucet ID.
    ///
    /// This function executes an on-chain program that calls the publisher's `get_entry` function
    /// and returns the result as an Entry object containing price, decimals, and timestamp.
    ///
    /// # Arguments
    ///
    /// * `client` - Mutable reference to miden client. Must be initialized first.
    /// * `network` - Network identifier (e.g., "devnet", "testnet")
    ///
    /// # Returns
    ///
    /// * `Result<Entry>` - The retrieved entry or an error with context
    pub async fn call(
        &self,
        client: &mut Client<FilesystemKeyStore>,
        network: &str,
    ) -> anyhow::Result<Entry> {
        let oracle_id = get_oracle_id(Path::new(PRAGMA_ACCOUNTS_STORAGE_FILE), network)?;
        let publisher_id = AccountId::from_hex(&self.publisher_id)?;
        client.import_account_by_id(publisher_id).await?;
        client.import_account_by_id(oracle_id).await?;
        client.sync_state().await?;
        let publisher = client
            .get_account(publisher_id)
            .await?
            .expect("Publisher account not found");

        let key = PairKey::parse(&self.pair)?;

        let publisher_entries_slot = StorageSlotName::new("pragma::publisher::entries")
            .map_err(|e| anyhow::anyhow!("Invalid storage slot name: {e:?}"))?;
        let foreign_account = ForeignAccount::public(
            publisher.id(),
            AccountFetch::new().with_storage(StorageMapFetch::Slots(
                AccountStorageRequirements::new([(
                    publisher_entries_slot,
                    &[StorageMapKey::new(key.key)],
                )]),
            )),
        )?;
        let tx_script_code = format!(
            "
            use oracle_component::oracle_module
            use miden::core::sys

            @transaction_script
            pub proc main
                {push_key}
                push.0.0
                push.{account_id_suffix} push.{account_id_prefix}
                call.oracle_module::get_entry
                exec.sys::truncate_stack
            end
            ",
            push_key = key.push(),
            account_id_prefix = publisher_id.prefix().as_u64(),
            account_id_suffix = publisher_id.suffix(),
        );

        let oracle_lib = get_oracle_v1_component_library();
        let get_entry_script = CodeBuilder::default()
            .with_dynamically_linked_package(&*oracle_lib)
            .map_err(|e| anyhow::anyhow!("Error while setting up the component library: {e:?}"))?
            .compile_tx_script(tx_script_code)
            .map_err(|e| anyhow::anyhow!("Error while compiling the script: {e:?}"))?;
        let mut foreign_accounts_map: BTreeMap<AccountId, ForeignAccount> = BTreeMap::new();
        foreign_accounts_map.insert(foreign_account.account_id(), foreign_account);
        let output_stack = client
            .execute_program(
                oracle_id,
                get_entry_script,
                AdviceInputs::default(),
                foreign_accounts_map,
            )
            .await
            .map_err(|e| anyhow::anyhow!("Error executing transaction: {:?}", e))?;
        Ok(Entry {
            pair: key.pair,
            price: output_stack[2].as_canonical_u64(),
            decimals: output_stack[1].as_canonical_u64() as u32,
            timestamp: output_stack[0].as_canonical_u64(),
            num_sources: output_stack[3].as_canonical_u64(),
        })
    }
}
