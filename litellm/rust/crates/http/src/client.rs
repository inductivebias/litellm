//! HTTP requests keep their client's egress policy through building and execution.

use crate::Error;
use reqwest::{
    Body, IntoUrl, Method, Request, Response,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde::Serialize;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Client {
    inner: reqwest::Client,
    restricted: bool,
}

impl Client {
    pub(crate) fn new(client: reqwest::Client) -> Self {
        Self {
            inner: client,
            restricted: false,
        }
    }

    pub(crate) fn restricted(inner: reqwest::Client) -> Self {
        Self {
            inner,
            restricted: true,
        }
    }

    pub fn request(&self, method: Method, url: impl IntoUrl) -> RequestBuilder {
        RequestBuilder {
            inner: self.inner.request(method, url),
            client: self.clone(),
        }
    }

    pub fn get(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::GET, url)
    }
    pub fn post(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::POST, url)
    }
    pub fn put(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::PUT, url)
    }
    pub fn patch(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::PATCH, url)
    }
    pub fn delete(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::DELETE, url)
    }
    pub fn head(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::HEAD, url)
    }

    pub async fn execute(&self, request: Request) -> Result<Response, Error> {
        if self.restricted {
            crate::egress::check(&request)?;
        }
        Ok(self.inner.execute(request).await?)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test() -> Self {
        Self::new(
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("a client without TLS or proxy settings builds"),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn wrap_for_test(client: reqwest::Client) -> Self {
        Self::new(client)
    }
}

/// A request builder cannot expose the underlying unrestricted client.
#[derive(veil::Redact)]
pub struct RequestBuilder {
    #[redact]
    inner: reqwest::RequestBuilder,
    client: Client,
}

impl RequestBuilder {
    pub fn header<K, V>(self, key: K, value: V) -> Self
    where
        HeaderName: TryFrom<K>,
        <HeaderName as TryFrom<K>>::Error: Into<http::Error>,
        HeaderValue: TryFrom<V>,
        <HeaderValue as TryFrom<V>>::Error: Into<http::Error>,
    {
        Self {
            inner: self.inner.header(key, value),
            ..self
        }
    }

    pub fn headers(self, headers: HeaderMap) -> Self {
        Self {
            inner: self.inner.headers(headers),
            ..self
        }
    }
    pub fn body(self, body: impl Into<Body>) -> Self {
        Self {
            inner: self.inner.body(body),
            ..self
        }
    }
    pub fn json<T: Serialize + ?Sized>(self, value: &T) -> Self {
        Self {
            inner: self.inner.json(value),
            ..self
        }
    }
    pub fn form<T: Serialize + ?Sized>(self, value: &T) -> Self {
        Self {
            inner: self.inner.form(value),
            ..self
        }
    }
    pub fn query<T: Serialize + ?Sized>(self, value: &T) -> Self {
        Self {
            inner: self.inner.query(value),
            ..self
        }
    }
    pub fn bearer_auth(self, token: impl std::fmt::Display) -> Self {
        Self {
            inner: self.inner.bearer_auth(token),
            ..self
        }
    }
    pub fn basic_auth<U: std::fmt::Display, P: std::fmt::Display>(
        self,
        user: U,
        password: Option<P>,
    ) -> Self {
        Self {
            inner: self.inner.basic_auth(user, password),
            ..self
        }
    }
    pub fn timeout(self, timeout: Duration) -> Self {
        Self {
            inner: self.inner.timeout(timeout),
            ..self
        }
    }
    pub fn multipart(self, form: reqwest::multipart::Form) -> Self {
        Self {
            inner: self.inner.multipart(form),
            ..self
        }
    }
    pub fn version(self, version: http::Version) -> Self {
        Self {
            inner: self.inner.version(version),
            ..self
        }
    }
    pub fn try_clone(&self) -> Option<Self> {
        Some(Self {
            inner: self.inner.try_clone()?,
            client: self.client.clone(),
        })
    }
    pub fn build(self) -> Result<Request, reqwest::Error> {
        self.inner.build()
    }
    pub async fn send(self) -> Result<Response, Error> {
        self.client.execute(self.inner.build()?).await
    }
}
