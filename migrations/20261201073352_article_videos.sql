-- Video news: a video is an article with media_type = 'video' plus one row in article_videos.
-- (ADD COLUMN IF NOT EXISTS is MariaDB syntax.)

ALTER TABLE articles
  ADD COLUMN IF NOT EXISTS media_type VARCHAR(10) NOT NULL DEFAULT 'article' AFTER kind,
  ADD KEY idx_articles_media (media_type, status, published_at);

CREATE TABLE IF NOT EXISTS article_videos (
    article_id INT PRIMARY KEY,
    file_path  VARCHAR(500) NOT NULL,              -- /uploads/videos/2026/12/xxxx.mp4
    mime_type  VARCHAR(50)  NOT NULL DEFAULT '',
    size_bytes BIGINT       NOT NULL DEFAULT 0,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP,
    KEY idx_article_videos_path (file_path),
    CONSTRAINT fk_av_article FOREIGN KEY (article_id) REFERENCES articles(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;