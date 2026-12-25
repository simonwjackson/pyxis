//! `core.storage.get` and `core.storage.set` (D158): the storage setting of the core that
//! answers, for copies of the caller's account's files from other cores.

use super::auth_required;
use crate::accounts::AuthContext;
use crate::api::AppState;
use crate::federation::engine::Engine;
use crate::federation::media::room::StorageReport;
use crate::federation::media::storage::{Change, LimitSetting, Source};
use crate::rpc::contract::{
    CoreStorageOutcome, CoreStorageSetRequest, EmptyRequest, RpcCoreStorage, RpcFailure,
    RpcResponse, RpcStorageHeldBack, RpcStorageLimit, RpcStorageReserve, RpcStorageSource,
};

pub(super) fn get(state: &AppState, auth: Option<AuthContext>, _: EmptyRequest) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let outcome = match engine_for(state, auth.account_id.as_str()) {
        Err(failure) => CoreStorageOutcome::Unavailable(failure),
        Ok(engine) => answer(engine.media_storage()),
    };
    RpcResponse::CoreStorageGet(outcome)
}

pub(super) fn set(
    state: &AppState,
    auth: Option<AuthContext>,
    request: CoreStorageSetRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let outcome = match (
        engine_for(state, auth.account_id.as_str()),
        change(&request),
    ) {
        (Err(failure), _) => CoreStorageOutcome::Unavailable(failure),
        (_, Err(failure)) => CoreStorageOutcome::Rejected(failure),
        (Ok(engine), Ok(change)) => answer(engine.media_storage_set(change)),
    };
    RpcResponse::CoreStorageSet(outcome)
}

/// The running engine, when the caller's account is federated on this core.
fn engine_for<'a>(state: &'a AppState, local: &str) -> Result<&'a Engine, RpcFailure> {
    let engine = state.federation.get().ok_or_else(|| {
        RpcFailure::permanent(
            "storage.unavailable",
            "federation is off on this core, so it copies nothing from other cores",
        )
    })?;
    let federated = engine.read(|s| s.binding_for_local(local).is_some());
    if !federated {
        return Err(RpcFailure::permanent(
            "storage.unavailable",
            "this account is not federated on this core",
        ));
    }
    Ok(engine)
}

fn change(request: &CoreStorageSetRequest) -> Result<Change, RpcFailure> {
    if request.limit.is_none() && request.reserve.is_none() {
        return Err(RpcFailure::permanent(
            "storage.noChange",
            "name a limit, a reserve, or both",
        ));
    }
    Ok(Change {
        limit: request.limit.map(|limit| match limit {
            RpcStorageLimit::Unlimited => LimitSetting::Unlimited,
            RpcStorageLimit::Bytes(bytes) => LimitSetting::Bytes(bytes),
        }),
        reserve_bytes: request.reserve.map(|reserve| match reserve {
            RpcStorageReserve::Default => None,
            RpcStorageReserve::Bytes(bytes) => Some(bytes),
        }),
    })
}

fn answer(report: Result<StorageReport, String>) -> CoreStorageOutcome {
    match report {
        Ok(report) => CoreStorageOutcome::Ready(rpc_storage(report)),
        Err(error) => {
            CoreStorageOutcome::Unavailable(RpcFailure::retryable("storage.unavailable", error))
        }
    }
}

fn source(source: Source) -> RpcStorageSource {
    match source {
        Source::Setting => RpcStorageSource::Setting,
        Source::Environment => RpcStorageSource::Environment,
        Source::Default => RpcStorageSource::Default,
    }
}

fn rpc_storage(report: StorageReport) -> RpcCoreStorage {
    RpcCoreStorage {
        limit_bytes: report.limit_bytes,
        limit_source: source(report.limit_source),
        reserve_bytes: report.reserve_bytes,
        reserve_source: source(report.reserve_source),
        reserve_floor_bytes: report.reserve_floor_bytes,
        reserve_percent: report.reserve_percent,
        filesystem_bytes: report.filesystem_bytes,
        available_bytes: report.available_bytes,
        media_bytes: report.media_bytes,
        copy_bytes: report.copy_bytes,
        partial_bytes: report.partial_bytes,
        room_bytes: report.room_bytes,
        held_back: RpcStorageHeldBack {
            files: report.held_back.files,
            bytes: report.held_back.bytes,
            by_limit: report.held_back.by_limit,
            by_reserve: report.held_back.by_reserve,
        },
    }
}
