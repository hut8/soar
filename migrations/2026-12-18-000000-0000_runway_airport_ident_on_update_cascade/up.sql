-- Let the airport loader change an airport's ident (OurAirports renames and
-- reuses idents) without breaking the runways that reference it by ident.
-- safety-assured:start
-- runways is small (~50k rows), so validating the constraint inline is quick.
ALTER TABLE runways
    DROP CONSTRAINT fk_runway_airport_ident,
    ADD CONSTRAINT fk_runway_airport_ident
        FOREIGN KEY (airport_ident) REFERENCES airports (ident) ON UPDATE CASCADE;
-- safety-assured:end
