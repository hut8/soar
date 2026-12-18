-- safety-assured:start
ALTER TABLE runways
    DROP CONSTRAINT fk_runway_airport_ident,
    ADD CONSTRAINT fk_runway_airport_ident
        FOREIGN KEY (airport_ident) REFERENCES airports (ident);
-- safety-assured:end
