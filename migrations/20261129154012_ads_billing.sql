-- Add migration script here
-- Ad manager: client details, billing, payments and the live-statistics token.
-- Written for MariaDB (ADD COLUMN IF NOT EXISTS), so it is safe to run more than once.
-- Money is stored in minor units (cents / paisa): 1500.50 is stored as 150050.

ALTER TABLE ads
  ADD COLUMN IF NOT EXISTS client_name    VARCHAR(120) NOT NULL DEFAULT ''     AFTER title,
  ADD COLUMN IF NOT EXISTS company_name   VARCHAR(160) NOT NULL DEFAULT ''     AFTER client_name,
  ADD COLUMN IF NOT EXISTS client_phone   VARCHAR(40)  NOT NULL DEFAULT ''     AFTER company_name,
  ADD COLUMN IF NOT EXISTS client_email   VARCHAR(160) NOT NULL DEFAULT ''     AFTER client_phone,
  ADD COLUMN IF NOT EXISTS client_address VARCHAR(500) NOT NULL DEFAULT ''     AFTER client_email,
  -- 'none' | 'flat' | 'daily' | 'hourly' | 'cpc' | 'cpm'   (existing ads stay 'none' = no charge)
  ADD COLUMN IF NOT EXISTS billing_type   VARCHAR(10)  NOT NULL DEFAULT 'none' AFTER client_address,
  -- price per click / per 1,000 views / per day / per hour, or the flat price, in minor units
  ADD COLUMN IF NOT EXISTS rate_minor     BIGINT       NOT NULL DEFAULT 0      AFTER billing_type,
  -- secret that lets the client read the live numbers of this one ad (nothing else)
  ADD COLUMN IF NOT EXISTS track_token    VARCHAR(32)  NULL;

UPDATE ads SET track_token = LEFT(SHA2(CONCAT(UUID(), RAND(), id), 256), 32) WHERE track_token IS NULL;

ALTER TABLE ads ADD UNIQUE INDEX IF NOT EXISTS uq_ads_track_token (track_token);

-- Every payment received for an ad. "Paid" is the sum of these rows; "due" is cost - paid.
CREATE TABLE IF NOT EXISTS ad_payments (
    id INT AUTO_INCREMENT PRIMARY KEY,
    ad_id INT NOT NULL,
    amount_minor BIGINT NOT NULL,
    paid_on DATE NOT NULL,
    method VARCHAR(40) NOT NULL DEFAULT '',
    note VARCHAR(200) NOT NULL DEFAULT '',
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    KEY idx_ad_payments_ad (ad_id),
    CONSTRAINT fk_ad_payments_ad FOREIGN KEY (ad_id) REFERENCES ads(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;