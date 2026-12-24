mod auth;
mod dashboard;
mod generator;
mod handler;
mod live;
mod return_address;
mod route;
mod schema;
mod state;
mod utils;
mod v1;
mod wcif_schedule;

#[cfg(test)]
mod api_tests;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::http::{
    header::{AUTHORIZATION, CONTENT_TYPE},
    Method,
};

use tokio::net::TcpListener;

use generator::GeneratorConfig;
use route::create_router;
use state::{AppState, Settings};
use tower_http::cors::{Any, CorsLayer};

#[tokio::main]
async fn main() {
    let port = std::env::var("PORT").unwrap_or_else(|_| "3000".to_string());

    let config = GeneratorConfig::from_env().unwrap_or_else(|err| {
        eprintln!("Invalid generated competition settings: {}", err);
        std::process::exit(1);
    });
    let settings = Settings::from_env().unwrap_or_else(|err| {
        eprintln!("Invalid settings: {}", err);
        std::process::exit(1);
    });
    let state = Arc::new(AppState::new(config).with_settings(settings));
    if let Err(err) = generator::check(&state.config, state.competition().start_date) {
        eprintln!("Invalid generated competition settings: {}", err);
        std::process::exit(1);
    }

    let app = create_router(state.clone()).layer(
        CorsLayer::new()
            .allow_origin(Any)
            .allow_headers([AUTHORIZATION, CONTENT_TYPE])
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PATCH,
                Method::PUT,
                Method::DELETE,
            ]),
    );

    let competition = state.competition();
    println!(
        "Generated competition {} ({}, {} day(s), {} persons)",
        competition.id,
        competition.start_date,
        competition.number_of_days,
        competition.persons.len()
    );
    println!("Server started successfully on port {}", port);
    println!(
        "Competitions and a form to generate new ones: http://localhost:{}/",
        port
    );

    let listener = TcpListener::bind(format!("0.0.0.0:{}", port))
        .await
        .unwrap();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .unwrap();
}
