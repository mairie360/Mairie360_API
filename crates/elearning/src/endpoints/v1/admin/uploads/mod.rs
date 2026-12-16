//! `POST /api/v1/admin/elearning/uploads/`: an administrator asks where to send the file of a new
//! content (PDF or video). The browser `PUT`s the file straight to the bucket with the signed URL,
//! then creates or replaces the formation with the returned `upload_key` on the content.

pub mod check;
pub mod doc;
pub mod key;
pub mod post;

pub fn config(cfg: &mut actix_web::web::ServiceConfig) {
    cfg.service(actix_web::web::scope("/uploads").service(post::endpoint::create_upload));
}
