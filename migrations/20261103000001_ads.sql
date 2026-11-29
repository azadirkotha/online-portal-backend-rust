-- Advertisements. The places an ad can appear in are fixed in code (SLOTS in src/models/ad.rs):
-- an ad is assigned to any number of slots of its own kind (banner = wide strip, box = rectangle).
CREATE TABLE IF NOT EXISTS ads (
    id INT AUTO_INCREMENT PRIMARY KEY,
    title VARCHAR(120) NOT NULL,               -- shown to the team, and used as the picture's alt text
    kind VARCHAR(10) NOT NULL,                 -- 'banner' | 'box'
    image VARCHAR(500) NOT NULL DEFAULT '',
    link_url VARCHAR(500) NOT NULL DEFAULT '', -- where a click goes (optional)
    new_tab BOOLEAN NOT NULL DEFAULT TRUE,
    starts_on DATE NULL,                       -- NULL = from now on
    ends_on DATE NULL,                         -- NULL = no end (the last day is included)
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    impressions BIGINT NOT NULL DEFAULT 0,
    clicks BIGINT NOT NULL DEFAULT 0,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP,
    KEY idx_ads_live (is_active, starts_on, ends_on)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS ad_slot_ads (
    slot_key VARCHAR(40) NOT NULL,
    ad_id INT NOT NULL,
    PRIMARY KEY (slot_key, ad_id),
    KEY idx_ad_slot_ads_ad (ad_id),
    CONSTRAINT fk_ad_slot_ads_ad FOREIGN KEY (ad_id) REFERENCES ads(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

INSERT IGNORE INTO permissions (name) VALUES ('ad:read'), ('ad:write');
