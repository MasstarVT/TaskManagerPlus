//! Windows system data collectors (the Services layer of the original app): live metrics,
//! processes, services, startup inventory, system specs, and the health metric bag.

pub mod bag;
pub mod processes;
pub mod sampler;
pub mod services;
pub mod startup;
pub mod system;
