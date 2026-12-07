//! `/{chat_id}/attachments/`: the files of the messages of a chat.
//!
//! The API never relays a file. A member asks for a presigned `PUT` (`POST`), their browser sends
//! the file straight to the object storage, and the message they post names it in
//! `attachment_ids` (see [`rules`]). A member then downloads it through a presigned `GET`
//! (`GET /{attachment_id}/`).

pub mod doc;
pub mod endpoint;
pub mod rules;
pub mod view;

pub fn config(cfg: &mut actix_web::web::ServiceConfig) {
    cfg.service(
        actix_web::web::scope("/attachments")
            .service(endpoint::sign_attachment)
            .service(endpoint::download_attachment),
    );
}
