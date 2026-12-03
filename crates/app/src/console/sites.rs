//! `/sites`: the sources list lives at `/`; per-source pages live below.
//!
//! The URL keeps the old dashboard's `/sites/{id}` scheme so bookmarks and
//! links in alert messages still work.

use topcoat::{
    Result,
    context::Cx,
    router::{error::see_other, page},
    view::View,
};

pub mod source_id;

#[page]
async fn sites_page(cx: &Cx) -> Result<impl View> {
    Err::<(), _>(see_other("/").into())
}
