//! Read-only queries behind the public video API (published video news only).

use serde::Serialize;
use sqlx::{MySql, MySqlPool, QueryBuilder};

use super::public_news::Ref;

/// Slides in a carousel (home, category and tag pages).
pub const DEFAULT_LIMIT: i64 = 12;
pub const MAX_LIMIT: i64 = 50;
/// Videos per category on the video page.
pub const PER_CATEGORY: i64 = 7;
pub const MAX_PER_CATEGORY: i64 = 20;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct VideoCard {
    pub id: i32,
    pub title: String,
    pub slug: String,
    pub summary: String,
    pub featured_image: String,
    pub featured_image_caption: String,
    pub kind: String,
    /// always "video"; present so the site can reuse the same card component
    pub media_type: String,
    pub view_count: i32,
    pub published_at: Option<String>,
    /// "upload" or "youtube"
    pub video_source: String,
    /// absolute URL of the video file ("" for YouTube videos)
    pub video_url: String,
    /// video/mp4 or video/webm ("" for YouTube videos)
    pub video_mime: String,
    /// 11-char YouTube id ("" for uploaded videos)
    pub youtube_id: String,
}

#[derive(Debug, Serialize)]
pub struct VideoList {
    pub items: Vec<VideoCard>,
    pub page: i64,
    pub per_page: i64,
    pub total: i64,
    pub total_pages: i64,
}

/// A video list that belongs to one category or one tag.
#[derive(Debug, Serialize)]
pub struct ScopedVideos {
    pub scope: Ref,
    #[serde(flatten)]
    pub list: VideoList,
}

/// One block of the video page.
#[derive(Debug, Serialize)]
pub struct CategoryVideos {
    pub category: Ref,
    pub total: i64,
    /// true when the category has more videos than shown ("see more" button)
    pub has_more: bool,
    pub videos: Vec<VideoCard>,
}

#[derive(Debug, Serialize)]
pub struct VideosByCategory {
    pub categories: Vec<CategoryVideos>,
}

const VIDEO_CARD: &str = "a.id, a.title, a.slug, a.summary, a.featured_image, a.featured_image_caption, a.kind, a.media_type, a.view_count,
                          DATE_FORMAT(a.published_at, '%Y-%m-%dT%H:%i:%s') AS published_at,
                          CASE WHEN v.file_path LIKE 'youtube:%' THEN 'youtube' ELSE 'upload' END AS video_source,
                          CASE WHEN v.file_path LIKE 'youtube:%' THEN '' ELSE v.file_path END AS video_url,
                          CASE WHEN v.file_path LIKE 'youtube:%' THEN '' ELSE v.mime_type END AS video_mime,
                          CASE WHEN v.file_path LIKE 'youtube:%' THEN SUBSTRING(v.file_path, 9) ELSE '' END AS youtube_id";

const FROM_VIDEOS: &str =
    " FROM articles a JOIN article_videos v ON v.article_id = a.id WHERE a.status = 'published' AND a.media_type = 'video'";

enum Scope {
    All,
    Category(i32),
    Tag(i32),
}

fn push_scope(qb: &mut QueryBuilder<'_, MySql>, scope: &Scope) {
    match scope {
        Scope::All => {}
        Scope::Category(id) => {
            qb.push(" AND EXISTS (SELECT 1 FROM article_categories ac WHERE ac.article_id = a.id AND ac.category_id = ")
                .push_bind(*id)
                .push(")");
        }
        Scope::Tag(id) => {
            qb.push(" AND EXISTS (SELECT 1 FROM article_tags x WHERE x.article_id = a.id AND x.tag_id = ")
                .push_bind(*id)
                .push(")");
        }
    }
}

fn absolute(base: &str, mut c: VideoCard) -> VideoCard {
    if c.featured_image.starts_with('/') {
        c.featured_image = format!("{base}{}", c.featured_image);
    }
    if c.video_url.starts_with('/') {
        c.video_url = format!("{base}{}", c.video_url);
    }
    // a YouTube video without a poster uses its YouTube thumbnail
    if c.featured_image.is_empty() && !c.youtube_id.is_empty() {
        c.featured_image = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", c.youtube_id);
    }
    c
}

async fn fetch(pool: &MySqlPool, base: &str, scope: Scope, page: i64, per_page: i64) -> Result<VideoList, sqlx::Error> {
    let page = page.max(1);

    let mut qb = QueryBuilder::<MySql>::new(format!("SELECT {VIDEO_CARD}{FROM_VIDEOS}"));
    push_scope(&mut qb, &scope);
    qb.push(" ORDER BY a.published_at DESC, a.id DESC LIMIT ")
        .push_bind(per_page)
        .push(" OFFSET ")
        .push_bind((page - 1) * per_page);
    let items: Vec<VideoCard> = qb
        .build_query_as::<VideoCard>()
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|c| absolute(base, c))
        .collect();

    let mut cq = QueryBuilder::<MySql>::new(format!("SELECT COUNT(*){FROM_VIDEOS}"));
    push_scope(&mut cq, &scope);
    let total: i64 = cq.build_query_scalar().fetch_one(pool).await?;

    Ok(VideoList { items, page, per_page, total, total_pages: ((total + per_page - 1) / per_page).max(1) })
}

/// Newest videos of the whole site (home page carousel).
pub async fn all(pool: &MySqlPool, base: &str, page: i64, per_page: i64) -> Result<VideoList, sqlx::Error> {
    fetch(pool, base, Scope::All, page, per_page).await
}

/// Videos of one category (category page carousel / "see more" list).
pub async fn for_category(
    pool: &MySqlPool,
    base: &str,
    slug: &str,
    page: i64,
    per_page: i64,
) -> Result<Option<ScopedVideos>, sqlx::Error> {
    let cat = sqlx::query_as::<_, Ref>("SELECT id, name, slug FROM categories WHERE slug = ? AND is_active = 1")
        .bind(slug)
        .fetch_optional(pool)
        .await?;
    let Some(cat) = cat else { return Ok(None) };
    let list = fetch(pool, base, Scope::Category(cat.id), page, per_page).await?;
    Ok(Some(ScopedVideos { scope: cat, list }))
}

/// Videos of one tag (tag page carousel).
pub async fn for_tag(
    pool: &MySqlPool,
    base: &str,
    slug: &str,
    page: i64,
    per_page: i64,
) -> Result<Option<ScopedVideos>, sqlx::Error> {
    let tag = sqlx::query_as::<_, Ref>("SELECT id, name, slug FROM tags WHERE slug = ?")
        .bind(slug)
        .fetch_optional(pool)
        .await?;
    let Some(tag) = tag else { return Ok(None) };
    let list = fetch(pool, base, Scope::Tag(tag.id), page, per_page).await?;
    Ok(Some(ScopedVideos { scope: tag, list }))
}

/// The video page: every category that has videos, with its newest `per` videos.
pub async fn by_category(pool: &MySqlPool, base: &str, per: i64) -> Result<VideosByCategory, sqlx::Error> {
    let cats: Vec<Ref> = sqlx::query_as(
        "SELECT c.id, c.name, c.slug
           FROM categories c
          WHERE c.is_active = 1
            AND EXISTS (
                SELECT 1
                  FROM article_categories ac
                  JOIN articles a ON a.id = ac.article_id AND a.status = 'published' AND a.media_type = 'video'
                  JOIN article_videos v ON v.article_id = a.id
                 WHERE ac.category_id = c.id
            )
          ORDER BY c.sort_order, c.name",
    )
    .fetch_all(pool)
    .await?;

    let mut categories = Vec::with_capacity(cats.len());
    for cat in cats {
        let list = fetch(pool, base, Scope::Category(cat.id), 1, per).await?;
        categories.push(CategoryVideos {
            category: cat,
            total: list.total,
            has_more: list.total > per,
            videos: list.items,
        });
    }
    Ok(VideosByCategory { categories })
}