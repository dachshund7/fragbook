use std::sync::Arc;

use clap::Parser;

#[derive(Parser)]
pub(crate) struct Args {
    pub file: Option<Arc<str>>,
}
