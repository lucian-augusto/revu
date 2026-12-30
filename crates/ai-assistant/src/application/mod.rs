//! The use-case service behind the inbound port.

mod project_copy;
mod service;

pub use project_copy::copy_project;
pub use service::AssistantService;
