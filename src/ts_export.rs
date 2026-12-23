/// Module to trigger TypeScript type generation via ts-rs
/// Run `cargo test ts_export` to generate TypeScript types
#[cfg(test)]
mod tests {
    use ts_rs::{Config, TS};

    use crate::actions::PaginationMetadata;
    use crate::actions::club_tow_fees::TowFeeView;
    use crate::actions::clubs::CreateClubRequest;
    use crate::actions::coverage::{
        CoverageGeoJsonResponse, FixesInHexResponse, HexReceiversResponse,
    };
    use crate::actions::flights::{FlightGap, PathPoint};
    use crate::actions::geocoding::ReverseGeocodeResponse;
    use crate::actions::payments::{CheckoutResponse, CreateChargeRequest, PaymentView};
    use crate::actions::receivers::{
        AircraftFixCount, AprsTypeCount, ReceiverAggregateStatsResponse, ReceiverStatisticsResponse,
    };
    use crate::actions::stripe_connect::{
        StripeConnectStatusView, StripeDashboardLinkResponse, StripeOnboardingResponse,
    };
    use crate::actions::views::{
        Aircraft, AircraftModelView, AircraftRegistrationView, AircraftView, AirportView,
        ClubJoinRequestView, ClubView, FlightView, LoginResponse, ModelDataView, RawMessageView,
        ReceiverStatusView, ReceiverView, RunwayEnd, RunwayView, UserView,
    };
    use crate::actions::weather::WeatherResponse;
    use crate::aircraft::AddressType;
    use crate::aircraft_images::{AircraftImage, AircraftImageCollection, AircraftImageSource};
    use crate::aircraft_registrations::{AirworthinessClass, LightSportType, RegistrantType};
    use crate::aircraft_types::{AircraftCategory, EngineType};
    use crate::airspace::{
        AirspaceClass, AirspaceGeoJson, AirspaceProperties, AirspaceSource, AirspaceType,
    };
    use crate::connection_status::BrowserConnectionStatus;
    use crate::coverage::{CoverageHexFeature, CoverageHexProperties};
    use crate::fixes::{Fix, FixWithAircraftInfo};
    use crate::flights::FlightState;
    use crate::geofence::{
        AircraftGeofence, CreateGeofenceRequest, Geofence, GeofenceDetailResponse,
        GeofenceExitEvent, GeofenceExitEventsResponse, GeofenceLayer, GeofenceListResponse,
        GeofenceSubscriber, GeofenceWithCounts, UpdateGeofenceRequest,
    };
    use crate::ingest_config::{DataStream, StreamFormat};
    use crate::locations::{Location, Point};
    use crate::payments::{PaymentStatus, PaymentType};
    use crate::push_subscriptions::{
        PushSubscriptionRequest, PushSubscriptionView, VapidPublicKeyResponse,
    };
    use crate::raw_messages_repo::{MessageSourceType, RawMessageResponse};
    use crate::receiver_alerts::{ReceiverAlertView, UpsertReceiverAlertRequest};
    use crate::tracker::{
        NearbyAircraftInfo, NearbyAirportInfo, TrackerAircraftInfo, TrackerFixResponse,
        TrackerFlightInfo,
    };
    use crate::watchlist::WatchlistEntry;

    #[test]
    fn export_types() {
        // ts-rs 12 changed Config::default() to Config::from_env()
        let cfg = Config::from_env();

        // Calling export() generates the .ts files
        Fix::export(&cfg).expect("Failed to export Fix type");
        BrowserConnectionStatus::export(&cfg)
            .expect("Failed to export BrowserConnectionStatus type");
        FixWithAircraftInfo::export(&cfg).expect("Failed to export FixWithAircraftInfo type");
        AircraftView::export(&cfg).expect("Failed to export AircraftView type");
        ModelDataView::export(&cfg).expect("Failed to export ModelDataView type");
        Aircraft::export(&cfg).expect("Failed to export Aircraft type");
        AircraftCategory::export(&cfg).expect("Failed to export AircraftCategory type");
        EngineType::export(&cfg).expect("Failed to export EngineType type");
        AircraftRegistrationView::export(&cfg)
            .expect("Failed to export AircraftRegistrationView type");
        AircraftModelView::export(&cfg).expect("Failed to export AircraftModelView type");
        AirworthinessClass::export(&cfg).expect("Failed to export AirworthinessClass type");
        LightSportType::export(&cfg).expect("Failed to export LightSportType type");
        RegistrantType::export(&cfg).expect("Failed to export RegistrantType type");
        ClubJoinRequestView::export(&cfg).expect("Failed to export ClubJoinRequestView type");
        ClubView::export(&cfg).expect("Failed to export ClubView type");
        CreateClubRequest::export(&cfg).expect("Failed to export CreateClubRequest type");
        // UpdateClubRequest is manually maintained in TypeScript (uses Option<Option<T>> patch semantics)
        TowFeeView::export(&cfg).expect("Failed to export TowFeeView type");
        FlightView::export(&cfg).expect("Failed to export FlightView type");
        FlightState::export(&cfg).expect("Failed to export FlightState type");
        AddressType::export(&cfg).expect("Failed to export AddressType type");
        UserView::export(&cfg).expect("Failed to export UserView type");
        ReceiverView::export(&cfg).expect("Failed to export ReceiverView type");
        AirportView::export(&cfg).expect("Failed to export AirportView type");
        RunwayView::export(&cfg).expect("Failed to export RunwayView type");
        RunwayEnd::export(&cfg).expect("Failed to export RunwayEnd type");

        // Geocoding types
        ReverseGeocodeResponse::export(&cfg).expect("Failed to export ReverseGeocodeResponse type");

        // Weather types
        WeatherResponse::export(&cfg).expect("Failed to export WeatherResponse type");

        // Location types
        Point::export(&cfg).expect("Failed to export Point type");
        Location::export(&cfg).expect("Failed to export Location type");

        // Geofence types
        GeofenceLayer::export(&cfg).expect("Failed to export GeofenceLayer type");
        Geofence::export(&cfg).expect("Failed to export Geofence type");
        CreateGeofenceRequest::export(&cfg).expect("Failed to export CreateGeofenceRequest type");
        UpdateGeofenceRequest::export(&cfg).expect("Failed to export UpdateGeofenceRequest type");
        GeofenceSubscriber::export(&cfg).expect("Failed to export GeofenceSubscriber type");
        AircraftGeofence::export(&cfg).expect("Failed to export AircraftGeofence type");
        GeofenceExitEvent::export(&cfg).expect("Failed to export GeofenceExitEvent type");
        GeofenceWithCounts::export(&cfg).expect("Failed to export GeofenceWithCounts type");
        GeofenceListResponse::export(&cfg).expect("Failed to export GeofenceListResponse type");
        GeofenceDetailResponse::export(&cfg).expect("Failed to export GeofenceDetailResponse type");
        GeofenceExitEventsResponse::export(&cfg)
            .expect("Failed to export GeofenceExitEventsResponse type");

        // Data stream types
        DataStream::export(&cfg).expect("Failed to export DataStream type");
        StreamFormat::export(&cfg).expect("Failed to export StreamFormat type");

        // Payment types
        PaymentType::export(&cfg).expect("Failed to export PaymentType type");
        PaymentStatus::export(&cfg).expect("Failed to export PaymentStatus type");
        PaymentView::export(&cfg).expect("Failed to export PaymentView type");
        CreateChargeRequest::export(&cfg).expect("Failed to export CreateChargeRequest type");
        CheckoutResponse::export(&cfg).expect("Failed to export CheckoutResponse type");

        // Stripe Connect types
        StripeOnboardingResponse::export(&cfg)
            .expect("Failed to export StripeOnboardingResponse type");
        StripeConnectStatusView::export(&cfg)
            .expect("Failed to export StripeConnectStatusView type");
        StripeDashboardLinkResponse::export(&cfg)
            .expect("Failed to export StripeDashboardLinkResponse type");

        // Auth types
        LoginResponse::export(&cfg).expect("Failed to export LoginResponse type");

        // Flight types
        FlightGap::export(&cfg).expect("Failed to export FlightGap type");
        PathPoint::export(&cfg).expect("Failed to export PathPoint type");

        // Aircraft image types
        AircraftImageSource::export(&cfg).expect("Failed to export AircraftImageSource type");
        AircraftImage::export(&cfg).expect("Failed to export AircraftImage type");
        AircraftImageCollection::export(&cfg)
            .expect("Failed to export AircraftImageCollection type");

        // Receiver status and raw message view types
        ReceiverStatusView::export(&cfg).expect("Failed to export ReceiverStatusView type");
        RawMessageView::export(&cfg).expect("Failed to export RawMessageView type");

        // Receiver aggregate stats types
        AprsTypeCount::export(&cfg).expect("Failed to export AprsTypeCount type");
        AircraftFixCount::export(&cfg).expect("Failed to export AircraftFixCount type");
        ReceiverAggregateStatsResponse::export(&cfg)
            .expect("Failed to export ReceiverAggregateStatsResponse type");
        ReceiverStatisticsResponse::export(&cfg)
            .expect("Failed to export ReceiverStatisticsResponse type");

        // Receiver alert types
        ReceiverAlertView::export(&cfg).expect("Failed to export ReceiverAlertView type");
        UpsertReceiverAlertRequest::export(&cfg)
            .expect("Failed to export UpsertReceiverAlertRequest type");

        // Push subscription types
        PushSubscriptionView::export(&cfg).expect("Failed to export PushSubscriptionView type");
        PushSubscriptionRequest::export(&cfg)
            .expect("Failed to export PushSubscriptionRequest type");
        VapidPublicKeyResponse::export(&cfg).expect("Failed to export VapidPublicKeyResponse type");

        // Raw message types
        MessageSourceType::export(&cfg).expect("Failed to export MessageSourceType type");
        RawMessageResponse::export(&cfg).expect("Failed to export RawMessageResponse type");

        // Watchlist types
        WatchlistEntry::export(&cfg).expect("Failed to export WatchlistEntry type");

        // Pagination types
        PaginationMetadata::export(&cfg).expect("Failed to export PaginationMetadata type");

        // Coverage types
        CoverageHexProperties::export(&cfg).expect("Failed to export CoverageHexProperties type");
        CoverageHexFeature::export(&cfg).expect("Failed to export CoverageHexFeature type");
        CoverageGeoJsonResponse::export(&cfg)
            .expect("Failed to export CoverageGeoJsonResponse type");
        FixesInHexResponse::export(&cfg).expect("Failed to export FixesInHexResponse type");
        HexReceiversResponse::export(&cfg).expect("Failed to export HexReceiversResponse type");

        // Airspace types
        AirspaceSource::export(&cfg).expect("Failed to export AirspaceSource type");
        AirspaceClass::export(&cfg).expect("Failed to export AirspaceClass type");
        AirspaceType::export(&cfg).expect("Failed to export AirspaceType type");
        AirspaceProperties::export(&cfg).expect("Failed to export AirspaceProperties type");
        AirspaceGeoJson::export(&cfg).expect("Failed to export AirspaceGeoJson type");

        // Tracker types
        TrackerFixResponse::export(&cfg).expect("Failed to export TrackerFixResponse type");
        TrackerAircraftInfo::export(&cfg).expect("Failed to export TrackerAircraftInfo type");
        TrackerFlightInfo::export(&cfg).expect("Failed to export TrackerFlightInfo type");
        NearbyAircraftInfo::export(&cfg).expect("Failed to export NearbyAircraftInfo type");
        NearbyAirportInfo::export(&cfg).expect("Failed to export NearbyAirportInfo type");
    }
}
