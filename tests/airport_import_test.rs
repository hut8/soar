//! Integration tests for importing OurAirports data with `upsert_airports`.
//!
//! OurAirports renames airports and gives a removed airport's ident to a new
//! one, so the import has to key on the airport id and move idents between rows.
mod common;

use common::TestDatabase;
use diesel::prelude::*;
use soar::airports::Airport;
use soar::airports_repo::AirportsRepository;
use soar::runways::Runway;
use soar::runways_repo::RunwaysRepository;
use soar::schema::{airports, runways};

fn airport(id: i32, ident: &str, name: &str) -> Airport {
    Airport::from_csv_line(&format!(
        r#"{id},"{ident}","small_airport","{name}",52.0,-1.0,100,"EU","GB","GB-ENG","Town","no",,,,,,,"#
    ))
    .expect("valid airport CSV line")
}

fn runway(id: i32, airport_ref: i32, airport_ident: &str) -> Runway {
    Runway::from_csv_line(&format!(
        r#"{id},{airport_ref},"{airport_ident}",2000,50,"GRS",0,0,"09",,,,,,"27",,,,,"#
    ))
    .expect("valid runway CSV line")
}

fn idents_by_id(conn: &mut PgConnection) -> Vec<(i32, String)> {
    airports::table
        .select((airports::id, airports::ident))
        .order(airports::id)
        .load(conn)
        .expect("load airports")
}

#[tokio::test]
async fn upsert_airports_handles_reassigned_and_swapped_idents() {
    let test_db = TestDatabase::new().await.expect("create test database");
    let pool = test_db.pool();
    let airports_repo = AirportsRepository::new(pool.clone());
    let runways_repo = RunwaysRepository::new(pool.clone());

    airports_repo
        .upsert_airports(vec![
            airport(1, "XX-0001", "Removed Field"),
            airport(2, "XX-0002", "Renamed Field"),
            airport(4, "XX-0004", "Swap A"),
            airport(5, "XX-0005", "Swap B"),
        ])
        .await
        .expect("first import");
    runways_repo
        .upsert_runways(vec![runway(10, 1, "XX-0001"), runway(20, 2, "XX-0002")])
        .await
        .expect("runways");

    // OurAirports removes airport 1 and gives its ident to new airport 3,
    // renames airport 2, and swaps the idents of airports 4 and 5.
    airports_repo
        .upsert_airports(vec![
            airport(2, "XX-0099", "Renamed Field"),
            airport(3, "XX-0001", "New Field"),
            airport(4, "XX-0005", "Swap A"),
            airport(5, "XX-0004", "Swap B"),
        ])
        .await
        .expect("second import succeeds");

    let mut conn = pool.get().expect("connection");
    assert_eq!(
        idents_by_id(&mut conn),
        vec![
            (1, "~1".to_string()),
            (2, "XX-0099".to_string()),
            (3, "XX-0001".to_string()),
            (4, "XX-0005".to_string()),
            (5, "XX-0004".to_string()),
        ]
    );

    // Runways follow their airport's ident change.
    let runway_idents: Vec<(i32, i32, String)> = runways::table
        .select((runways::id, runways::airport_ref, runways::airport_ident))
        .order(runways::id)
        .load(&mut conn)
        .expect("load runways");
    assert_eq!(
        runway_idents,
        vec![(10, 1, "~1".to_string()), (20, 2, "XX-0099".to_string())]
    );

    // A runway for the new airport can now be loaded.
    runways_repo
        .upsert_runways(vec![runway(30, 3, "XX-0001")])
        .await
        .expect("runway for the new airport");
}
