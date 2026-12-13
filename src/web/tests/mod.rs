mod auth;
mod builtins;
mod e2e;
mod profiles;

use super::router;
use crate::state::AppState;
use axum::{
    Router,
    response::Response,
    routing::{get, post},
};
