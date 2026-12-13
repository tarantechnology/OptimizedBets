//! OptimizedBets library: shared by the `optimizedbets` server and the
//! `ev-scan` CLI (one implementation of config, providers and the EV engine).

pub mod catalog;
pub mod config;
pub mod ev;
pub mod model;
pub mod poller;
pub mod refresh;
pub mod provider;
pub mod routes;
pub mod schedule;
pub mod screen;
pub mod slipsvc;
pub mod snapshot;
pub mod store;
