//! 跨边界三视图：接口契约、数据模型（ER）与异步事件流。
//!
//! 三个投影相互独立、共享图与 schema 契约，不反向依赖门面。

mod contracts;
mod data_model;
mod events;

pub use contracts::{
    ContractContainer, ContractEdge, ContractEndpointCard, ContractOptions, ContractPartyNode,
    ContractSide, ContractSummary, ContractsView, DEFAULT_CONTRACT_LIMIT, MAX_CONTRACT_EDGES,
    MAX_CONTRACT_LIMIT, MIN_CONTRACT_LIMIT, contracts_view,
};
pub use data_model::{
    DEFAULT_DATA_LIMIT, DEFAULT_ERD_HOPS, DataContainer, DataModelEdge, DataModelOptions,
    DataModelSummary, DataModelView, DataPartyNode, DataPartySide, DataTableNode, MAX_DATA_EDGES,
    MAX_DATA_LIMIT, MAX_ERD_HOPS, MIN_DATA_LIMIT, MIN_ERD_HOPS, TableOwnershipStatus,
    data_model_view,
};
pub use events::{
    EventChannelCard, EventContainer, EventEdge, EventPartyNode, EventSide, EventSummary,
    EventsOptions, EventsView, events_view,
};
