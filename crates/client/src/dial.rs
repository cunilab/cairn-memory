//! Tells a request that never left this machine from one whose outcome is unknown. Only an
//! old-wire send depends on it: resending one that did arrive could store it twice.

use std::cell::Cell;
use std::io;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport,
};

thread_local!(static REFUSED: Cell<bool> = const { Cell::new(false) });

/// An agent that records whether a request failed before a connection existed.
pub(crate) fn agent(config: Config) -> ureq::Agent {
    ureq::Agent::with_parts(config, Dial::default(), Resolve::default())
}

/// Forgets the previous request of this thread.
pub(crate) fn reset() {
    REFUSED.set(false);
}

/// Whether nothing of the request can have reached the server: DNS or the connection failed, or
/// its certificate was rejected, which TLS does before it sends any request byte.
pub(crate) fn unsent(error: &ureq::Error) -> bool {
    REFUSED.get()
        || matches!(error, ureq::Error::Io(error) if certificate(error))
}

fn certificate(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.to_string().starts_with("invalid peer certificate"))
}

#[derive(Debug, Default)]
struct Dial(DefaultConnector);

impl Connector for Dial {
    type Out = Box<dyn Transport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        self.0
            .connect(details, chained)
            .inspect_err(|_| REFUSED.set(true))
    }
}

#[derive(Debug, Default)]
struct Resolve(DefaultResolver);

impl Resolver for Resolve {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        self.0
            .resolve(uri, config, timeout)
            .inspect_err(|_| REFUSED.set(true))
    }
}
