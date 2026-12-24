//! Use cases: each service implements inbound ports by orchestrating the
//! domain and the outbound ports. The business rules stay in the domain.

mod inspector;
mod manager;
mod service;

pub use inspector::PullRequestInspector;
pub use manager::PullRequestManager;
pub use service::PullRequestService;
