use core::error::Error;
use core::marker::PhantomData;
use core::time::Duration;
use std::io::{self, BufRead as _, Cursor, Seek as _, SeekFrom, Write as _};
use std::time::Instant;

use bytes::buf::Reader;
use bytes::{Buf as _, Bytes};
use haste_core::demostream::{
    CmdFormat, CmdHeader, DemoStream, ReadCmdError, ReadCmdHeaderError, SeekableDemoStream,
};
use serde::Deserialize;

use crate::demostream::{read_cmd_header, scan_for_last_tick};
use crate::httpclient::HttpClient;

// thanks to Bulbasaur (/ johnpyp) for bringing up tv broadcasts in discord, see
// https://discord.com/channels/1275127765879754874/1276578605836668969/1289323757403504734; and
// for beginning implementing support for them in https://github.com/blukai/haste/pull/2.

// links to dig into:
// - https://developer.valvesoftware.com/wiki/Counter-Strike:_Global_Offensive_Broadcast
// - https://github.com/saul/demofile-net/pull/93
// - https://github.com/FlowingSPDG/gotv-plus-go

// request examples:
// - http://dist1-ord1.steamcontent.com/tv/18895867/sync
// - http://dist1-ord1.steamcontent.com/tv/18895867/0/start
// - http://dist1-ord1.steamcontent.com/tv/18895867/295/full
// - http://dist1-ord1.steamcontent.com/tv/18895867/296/delta

// csgo sources to dig into:
// - engine/demostreamhttp.cpp
// - engine/cl_broadcast.cpp

// in-game stream state flow (cl_broadcast):
// -> STREAM_START
// -> STREAM_MAP_LOADED
// -> STREAM_WAITING_FOR_KEYFRAME
// -> STREAM_FULLFRAME
// -> STREAM_BEFORE_DELTAFRAMES
// -> STREAM_DELTAFRAMES

const MAX_DELTAFRAME_RETRIES: u32 = 5;

// Valve's relay intermittently answers with 5xx or drops the connection mid-match. The fragment
// being fetched is still valid afterwards, so retrying the same url resumes the stream exactly
// where it left off, without a resync (and the /full snapshot replay that would come with it).
const MAX_TRANSIENT_RETRIES: u32 = 10;
const TRANSIENT_RETRY_INITIAL_DELAY: Duration = Duration::from_millis(500);
const TRANSIENT_RETRY_MAX_DELAY: Duration = Duration::from_secs(10);

// from wiresharking deadlock:
//   GET /tv/18895867/sync HTTP/1.1\r\n
//   user-agent: Valve/Steam HTTP Client 1.0 (1422450)\r\n
//   Host: dist1-ord1.steamcontent.com\r\n
//   Accept: text/html,*/*;q=0.9\r\n
//   accept-encoding: gzip,identity,*;q=0\r\n
//   accept-charset: ISO-8859-1,utf-8,*;q=0.7\r\n
//   \r\n
//   [Response in frame: 4227]
//   [Full request URI: http://dist1-ord1.steamcontent.com/tv/18895867/sync]
//
/// replica of valve/stream's request headers. fell free to use those when constructing your
/// [`HttpClient`].
pub fn default_headers(app_id: u32) -> Result<http::HeaderMap, http::header::InvalidHeaderValue> {
    use http::header::{self, HeaderMap, HeaderValue};

    let mut headers: HeaderMap = HeaderMap::default();

    headers.insert(
        header::USER_AGENT,
        format!("Valve/Steam HTTP Client 1.0 ({app_id})").try_into()?,
    );
    headers.insert(
        header::ACCEPT,
        HeaderValue::from_static("text/html,*/*;q=0.9"),
    );
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("gzip,identity,*;q=0"),
    );
    headers.insert(
        header::ACCEPT_CHARSET,
        HeaderValue::from_static("ISO-8859-1,utf-8,*;q=0.7"),
    );

    Ok(headers)
}

// ----
// broadcast http client

#[derive(Debug, Deserialize)]
pub struct SyncResponse {
    /// start tick of the current fragment
    pub tick: i32,
    pub endtick: i32,
    pub maxtick: i32,
    /// delay of this fragment from real-time, seconds
    pub rtdelay: f32,
    /// receive age: how many seconds since relay last received data from game server
    pub rcvage: f32,
    pub fragment: i32,
    /// numeric value index of signup fragment
    pub signup_fragment: i32,
    pub tps: i32,
    /// the interval between full keyframes, in seconds
    pub keyframe_interval: i32,
    pub map: String,
    pub protocol: i32,
}

#[derive(Debug)]
pub enum FragmentType {
    Delta,
    Full,
}

// TODO: move all BroadcastHttpClient's methods into BroadcastHttp and get rid of
// BroadcasHttpClient.

#[derive(thiserror::Error, Debug)]
pub enum BroadcastHttpClientError<HttpClientError: Send + Sync + 'static> {
    #[error("could not build request")]
    BuildRequestError(#[source] http::Error),
    #[error("http client error")]
    HttpClientError(#[from] HttpClientError),
    #[error("http status code error ({0})")]
    StatusCode(http::StatusCode),
    #[error("could not deserialize json")]
    JsonError(#[source] serde_json::Error),
    #[error("invalid fragment number ({0})")]
    InvalidFragment(i32),
}

impl<HttpClientError: Error + Send + Sync + 'static> BroadcastHttpClientError<HttpClientError> {
    /// Whether the request is worth repeating: the relay answered with a server error, or the
    /// connection failed before a complete response was received.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::StatusCode(status) => status.is_server_error(),
            Self::HttpClientError(_) => true,
            Self::BuildRequestError(_) | Self::JsonError(_) | Self::InvalidFragment(_) => false,
        }
    }
}

struct BroadcasHttpClient<'client, C: HttpClient + 'client> {
    http_client: C,
    base_url: String,
    _marker: PhantomData<&'client ()>,
}

impl<'client, C: HttpClient + 'client> BroadcasHttpClient<'client, C> {
    fn new(http_client: C, base_url: impl Into<String>) -> Self {
        Self {
            http_client,
            base_url: base_url.into(),
            _marker: PhantomData,
        }
    }

    async fn get_once(&self, url: &str) -> Result<Bytes, BroadcastHttpClientError<C::Error>> {
        let request = http::Request::builder()
            .method(http::Method::GET)
            .uri(url)
            .body(Bytes::default())
            .map_err(BroadcastHttpClientError::BuildRequestError)?;
        let response = self.http_client.execute(request).await?;
        if response.status().is_client_error() || response.status().is_server_error() {
            Err(BroadcastHttpClientError::StatusCode(response.status()))
        } else {
            Ok(response.into_body()?)
        }
    }

    /// Fetches `url`, retrying transient failures (see
    /// [`BroadcastHttpClientError::is_transient`]) with exponential backoff. 4xx responses are
    /// returned immediately: 404 in particular is how the relay signals that a fragment does not
    /// (yet or anymore) exist and is handled by the caller.
    async fn get(&self, url: &str) -> Result<Bytes, BroadcastHttpClientError<C::Error>> {
        let mut delay = TRANSIENT_RETRY_INITIAL_DELAY;
        let mut attempt: u32 = 0;
        loop {
            match self.get_once(url).await {
                Err(err) if err.is_transient() && attempt < MAX_TRANSIENT_RETRIES => {
                    attempt = attempt.saturating_add(1);
                    log::warn!(
                        "transient error fetching {url} (attempt {attempt}/{MAX_TRANSIENT_RETRIES}), retrying in {delay:?}: {err}"
                    );
                    tokio::time::sleep(delay).await;
                    delay = delay.saturating_mul(2).min(TRANSIENT_RETRY_MAX_DELAY);
                }
                result => return result,
            }
        }
    }

    // `SendGet( request, new CSyncRequest( m_SyncParams, nResync ) )`
    // call within the
    // `void CDemoStreamHttp::SendSync( int nResync )`
    async fn get_sync(&self) -> Result<SyncResponse, BroadcastHttpClientError<C::Error>> {
        let url = format!("{}/sync", self.base_url);
        serde_json::from_slice(&self.get(&url).await?).map_err(BroadcastHttpClientError::JsonError)
    }

    // `SendGet( CFmtStr( "/%d/start", m_SyncResponse.nSignupFragment ), new CStartRequest( ) )`
    // call within the
    // `bool CDemoStreamHttp::OnSync( int nResync )`.
    async fn get_start(
        &self,
        signup_fragment: i32,
    ) -> Result<Bytes, BroadcastHttpClientError<C::Error>> {
        if signup_fragment < 0 {
            return Err(BroadcastHttpClientError::InvalidFragment(signup_fragment));
        }
        let url = format!("{}/{signup_fragment}/start", self.base_url);
        self.get(&url).await
    }

    // void CDemoStreamHttp::RequestFragment( int nFragment, FragmentTypeEnum_t nType )
    async fn get_fragment(
        &self,
        fragment: i32,
        typ: FragmentType,
    ) -> Result<Bytes, BroadcastHttpClientError<C::Error>> {
        let path = match typ {
            FragmentType::Delta => "delta",
            FragmentType::Full => "full",
        };
        let url = format!("{}/{}/{}", self.base_url, fragment, path);
        self.get(&url).await
    }
}

// ----
// broadcast http

// StreamStateEnum_t (not 1:1, but similar enough);
#[derive(Debug)]
enum StreamState {
    Stop,
    Start,
    Fullframe,
    Deltaframes {
        num_retries: u32,
        fetch_after: Instant,
        catchup: bool,
    },
}

enum StreamBuffer {
    Last(Option<Reader<Bytes>>),
    Seekable(Cursor<Vec<u8>>),
}

pub struct BroadcastHttp<'client, C: HttpClient + 'client> {
    client: BroadcasHttpClient<'client, C>,
    stream_fragment: i32,
    keyframe_interval: Duration,
    signup_fragment: i32,
    sync_response: SyncResponse,
    stream_state: StreamState,
    stream_buffer: StreamBuffer,
    /// body of the last cmd read from a [`StreamBuffer::Last`] packet; a cheap (ref-counted)
    /// slice of the packet that keeps the returned bytes alive.
    cmd_body: Bytes,
    total_ticks: Option<i32>,
}

impl<'client, C: HttpClient + 'client> core::fmt::Debug for BroadcastHttp<'client, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("BroadcastHttp")
            .field("stream_fragment", &self.stream_fragment)
            .field("signup_fragment", &self.signup_fragment)
            .field("total_ticks", &self.total_ticks)
            .finish_non_exhaustive()
    }
}

impl<'client, C: HttpClient + 'client> BroadcastHttp<'client, C> {
    pub async fn start_streaming(
        http_client: C,
        base_url: impl Into<String>,
    ) -> Result<Self, BroadcastHttpClientError<C::Error>> {
        let client = BroadcasHttpClient::new(http_client, base_url);

        let sync_response = client.get_sync().await?;

        Ok(Self {
            client,
            stream_fragment: sync_response.fragment,
            // NOTE: a negative interval is treated as no interval.
            keyframe_interval: Duration::from_secs(u64::from(
                sync_response.keyframe_interval.max(0).unsigned_abs(),
            )),
            signup_fragment: sync_response.signup_fragment,
            sync_response,
            stream_state: StreamState::Start,
            stream_buffer: StreamBuffer::Last(None),
            cmd_body: Bytes::new(),
            total_ticks: None,
        })
    }

    /// buffer all packets. this enables seeking on [`DemoStream`].
    pub async fn start_streaming_and_buffer(
        http_client: C,
        base_url: impl Into<String>,
    ) -> Result<Self, BroadcastHttpClientError<C::Error>> {
        let mut this = Self::start_streaming(http_client, base_url).await?;
        this.stream_buffer = StreamBuffer::Seekable(Cursor::default());
        Ok(this)
    }

    pub const fn sync_response(&self) -> &SyncResponse {
        &self.sync_response
    }

    async fn handle_start(&mut self) -> Result<Bytes, BroadcastHttpClientError<C::Error>> {
        // bool CDemoStreamHttp::OnSync( int nResync )
        // DevMsg( "Broadcast: Buffering stream tick %d fragment %d signup fragment %d\n", m_SyncResponse.nStartTick, m_SyncResponse.nSignupFragment, m_SyncResponse.nSignupFragment );
        // m_nState = STATE_START;
        let stream_signup = self.client.get_start(self.signup_fragment).await?;

        self.stream_state = StreamState::Fullframe;
        log::debug!("entering state: {:?}", self.stream_state);

        Ok(stream_signup)
    }

    async fn handle_fullframe(&mut self) -> Result<Bytes, BroadcastHttpClientError<C::Error>> {
        let full = self
            .client
            .get_fragment(self.stream_fragment, FragmentType::Full)
            .await?;

        self.stream_state = StreamState::Deltaframes {
            num_retries: 0,
            fetch_after: Instant::now(),
            catchup: true,
        };
        log::debug!("entering state: {:?}", self.stream_state);

        Ok(full)
    }

    /// the arguments are the fields of the current [`StreamState::Deltaframes`] state.
    async fn handle_deltaframes(
        &mut self,
        mut num_retries: u32,
        mut fetch_after: Instant,
        mut catchup: bool,
    ) -> Result<Bytes, BroadcastHttpClientError<C::Error>> {
        // NOTE: loop simply allows to avoid going recursive, which is problematic in async context
        // and cannot be done without boxed futures.
        loop {
            if !catchup {
                // this branch most likely never will be taken :thinking:
                if fetch_after.elapsed() > Duration::ZERO {
                    catchup = true;
                    self.stream_state = StreamState::Deltaframes {
                        num_retries,
                        fetch_after,
                        catchup,
                    };
                    log::debug!("entering state: {:?}", self.stream_state);
                    continue;
                }

                let sleep_dur = fetch_after.duration_since(Instant::now());
                tokio::time::sleep(sleep_dur).await;
            }

            let start = Instant::now();
            match self
                .client
                .get_fragment(self.stream_fragment, FragmentType::Delta)
                .await
            {
                Ok(delta) => {
                    // NOTE: when state transitions from StreamState::Fullframe into
                    // StreamState::Deltaframes stream_fragment must not be incremented. both, full
                    // fragment and delta framgnet, are needed; otherwise it'll not be possible to
                    // parse packet entities.
                    self.stream_fragment = self.stream_fragment.saturating_add(1);
                    self.stream_state = StreamState::Deltaframes {
                        num_retries: 0,
                        fetch_after: self.next_fetch(start),
                        catchup,
                    };
                    log::debug!("entering state: {:?}", self.stream_state);

                    return Ok(delta);
                }
                Err(BroadcastHttpClientError::StatusCode(http::StatusCode::NOT_FOUND)) => {
                    if num_retries >= MAX_DELTAFRAME_RETRIES {
                        return Err(BroadcastHttpClientError::StatusCode(
                            http::StatusCode::NOT_FOUND,
                        ));
                    }

                    num_retries = num_retries.saturating_add(1);
                    fetch_after = self.next_fetch(start);
                    catchup = false;
                    self.stream_state = StreamState::Deltaframes {
                        num_retries,
                        fetch_after,
                        catchup,
                    };
                    log::debug!("entering state: {:?}", self.stream_state);
                }
                Err(source) => return Err(source),
            }
        }
    }

    /// when to fetch the next fragment after a fetch that started at `start`.
    fn next_fetch(&self, start: Instant) -> Instant {
        // NOTE: the interval is at most i32::MAX seconds, which no clock overflows on; should it
        // anyway, fetch right away.
        start.checked_add(self.keyframe_interval).unwrap_or(start)
    }

    // TODO: can a consumer pass buffer to http client to read body into to avoid allocations / or
    // what is the alternative?
    pub async fn next_packet(
        &mut self,
    ) -> Option<Result<Bytes, BroadcastHttpClientError<C::Error>>> {
        match match self.stream_state {
            StreamState::Stop => return None,
            StreamState::Start => self.handle_start().await,
            StreamState::Fullframe => self.handle_fullframe().await,
            StreamState::Deltaframes {
                num_retries,
                fetch_after,
                catchup,
            } => {
                self.handle_deltaframes(num_retries, fetch_after, catchup)
                    .await
            }
        } {
            Ok(packet) => {
                match self.stream_buffer {
                    StreamBuffer::Last(ref mut value) => {
                        *value = Some(
                            packet
                                // NOTE: clone is not cloning underlying bytes, but just increases
                                // ref count.
                                .clone()
                                .reader(),
                        );
                    }
                    StreamBuffer::Seekable(ref mut cursor) => {
                        cursor
                            .write_all(packet.as_ref())
                            // TODO: this should not panic. probably it's fine. there are very few
                            // things that could go wrong with Vec<u8> in rust.
                            .ok()?;
                        // invalidate last tick so that it can be re-scanned if needed.
                        self.total_ticks = None;
                    }
                }

                Some(Ok(packet))
            }

            Err(err) => {
                self.stream_state = StreamState::Stop;
                match err {
                    // tried hard, coudn't fetch. match ended (or maybe became unavailable)
                    BroadcastHttpClientError::StatusCode(http::StatusCode::NOT_FOUND) => None,
                    err => Some(Err(err)),
                }
            }
        }
    }
}

// ----
// demo stream

// NOTE: interacting with stream (read/seek) that has not packets is a developer error.
fn no_packet_error() -> io::Error {
    io::Error::other("attempted reading on BroadcastHttp with no packets")
}

// NOTE: this is a developer error.
fn not_seekable_error() -> io::Error {
    io::Error::other(
        "attempted invoking seek-related operation on BroadcastHttp constructed not with \
         `start_streaming_and_buffer`",
    )
}

impl<'client, C: HttpClient + 'client> DemoStream for BroadcastHttp<'client, C> {
    const CMD_FORMAT: CmdFormat = CmdFormat::Broadcast;

    // stream ops
    // ----

    /// errors if `next_packet` never succeded.
    fn is_at_eof(&mut self) -> Result<bool, io::Error> {
        match self.stream_buffer {
            StreamBuffer::Last(None) => Err(no_packet_error()),
            StreamBuffer::Last(Some(ref r)) => Ok(!r.get_ref().has_remaining()),
            StreamBuffer::Seekable(ref c) => Ok(c.position() >= c.get_ref().len() as u64),
        }
    }

    // cmd header
    // ----

    /// errors if `next_packet` never succeded.
    fn read_cmd_header(&mut self) -> Result<CmdHeader, ReadCmdHeaderError> {
        match self.stream_buffer {
            StreamBuffer::Last(None) => Err(no_packet_error().into()),
            StreamBuffer::Last(Some(ref mut r)) => read_cmd_header(r),
            StreamBuffer::Seekable(ref mut c) => read_cmd_header(c),
        }
    }

    // cmd
    // ----

    /// errors if `next_packet` never succeded.
    fn read_cmd(&mut self, cmd_header: &CmdHeader) -> Result<&[u8], ReadCmdError> {
        match self.stream_buffer {
            StreamBuffer::Last(None) => Err(no_packet_error().into()),

            StreamBuffer::Last(Some(ref mut r)) => {
                let size = cmd_header.body_size as usize;
                let bytes = r.get_mut();

                // it probably could be possible that body of the response was not transferred /
                // read correctly?
                if bytes.remaining() < size {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
                }

                self.cmd_body = bytes.split_to(size);
                Ok(&self.cmd_body)
            }

            StreamBuffer::Seekable(ref mut c) => {
                let size = cmd_header.body_size as usize;
                let pos = usize::try_from(c.position()).map_err(io::Error::other)?;

                // it probably could be possible that body of the response was not transferred /
                // read correctly?
                // NOTE: a cursor can be seeked past the end of its buffer.
                let end = pos.saturating_add(size);
                if c.get_ref().len() < end {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
                }

                // NOTE: Cursor's advance will not discard data from the underlying Vec<u8>
                c.consume(size);
                c.get_ref()
                    .get(pos..end)
                    .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof).into())
            }
        }
    }

    fn skip_cmd(&mut self, cmd_header: &CmdHeader) -> Result<(), io::Error> {
        match self.stream_buffer {
            StreamBuffer::Last(None) => Err(no_packet_error()),
            StreamBuffer::Last(Some(ref mut r)) => {
                let size = cmd_header.body_size as usize;
                let bytes = r.get_mut();
                if bytes.remaining() < size {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
                }
                bytes.advance(size);
                Ok(())
            }
            StreamBuffer::Seekable(ref mut c) => c
                .seek(SeekFrom::Current(i64::from(cmd_header.body_size)))
                .map(|_| ()),
        }
    }
}

impl<'client, C: HttpClient + 'client> SeekableDemoStream for BroadcastHttp<'client, C> {
    type TotalTicksError = ReadCmdHeaderError;

    /// errors if [`BroadcastHttp`] was not constructed with `start_reading_and_buffer`. othwerwise
    /// delegated to [`std::io::Cursor`].
    fn seek(&mut self, pos: SeekFrom) -> Result<u64, io::Error> {
        match self.stream_buffer {
            StreamBuffer::Last(_) => Err(not_seekable_error()),
            StreamBuffer::Seekable(ref mut c) => c.seek(pos),
        }
    }

    /// errors if [`BroadcastHttp`] was not constructed with `start_reading_and_buffer`.
    fn stream_position(&mut self) -> Result<u64, io::Error> {
        match self.stream_buffer {
            StreamBuffer::Last(_) => Err(not_seekable_error()),
            StreamBuffer::Seekable(ref mut c) => Ok(c.position()),
        }
    }

    /// errors if [`BroadcastHttp`] was not constructed with `start_reading_and_buffer`.
    fn stream_len(&mut self) -> Result<u64, io::Error> {
        match self.stream_buffer {
            StreamBuffer::Last(_) => Err(not_seekable_error()),
            StreamBuffer::Seekable(ref c) => Ok(c.get_ref().len() as u64),
        }
    }

    /// broadcasts have no header, so this is 0 (even if [`BroadcastHttp`] was not constructed
    /// with `start_reading_and_buffer`).
    fn start_position(&self) -> u64 {
        0
    }

    /// errors if [`BroadcastHttp`] was not constructed with `start_reading_and_buffer`.
    fn total_ticks(&mut self) -> Result<i32, ReadCmdHeaderError> {
        match self.stream_buffer {
            StreamBuffer::Last(_) => Err(not_seekable_error().into()),
            StreamBuffer::Seekable(_) => {
                if let Some(total_ticks) = self.total_ticks {
                    return Ok(total_ticks);
                }
                let total_ticks = scan_for_last_tick(self)?;
                self.total_ticks = Some(total_ticks);
                Ok(total_ticks)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::{AtomicU32, Ordering};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;

    #[derive(Debug, thiserror::Error)]
    #[error("mock transport error")]
    struct MockError;

    /// Answers requests in order with the queued statuses; `Err` simulates a transport failure.
    struct MockClient {
        responses: Mutex<VecDeque<Result<http::StatusCode, MockError>>>,
        calls: AtomicU32,
    }

    impl MockClient {
        fn new(responses: impl IntoIterator<Item = Result<http::StatusCode, MockError>>) -> Self {
            Self {
                responses: Mutex::new(responses.into_iter().collect()),
                calls: AtomicU32::new(0),
            }
        }
    }

    impl HttpClient for &MockClient {
        type Error = MockError;

        fn execute(
            &self,
            _request: http::Request<Bytes>,
        ) -> impl Future<Output = Result<http::Response<Result<Bytes, Self::Error>>, Self::Error>>
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let result = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("more requests than queued responses")
                .map(|status| {
                    http::Response::builder()
                        .status(status)
                        .body(Ok(Bytes::from_static(b"ok")))
                        .unwrap()
                });
            core::future::ready(result)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn get_retries_transient_errors_on_the_same_url() {
        let mock = MockClient::new([
            Ok(http::StatusCode::BAD_GATEWAY),
            Err(MockError),
            Ok(http::StatusCode::OK),
        ]);
        let client = BroadcasHttpClient::new(&mock, "http://relay");

        let body = client.get("http://relay/1/delta").await.unwrap();

        assert_eq!(body.as_ref(), b"ok");
        assert_eq!(mock.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn get_does_not_retry_client_errors() {
        let mock = MockClient::new([Ok(http::StatusCode::NOT_FOUND)]);
        let client = BroadcasHttpClient::new(&mock, "http://relay");

        let err = client.get("http://relay/1/delta").await.unwrap_err();

        assert!(matches!(
            err,
            BroadcastHttpClientError::StatusCode(http::StatusCode::NOT_FOUND)
        ));
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn get_gives_up_after_max_transient_retries() {
        let mock = MockClient::new(
            (0..=MAX_TRANSIENT_RETRIES).map(|_| Ok(http::StatusCode::SERVICE_UNAVAILABLE)),
        );
        let client = BroadcasHttpClient::new(&mock, "http://relay");

        let err = client.get("http://relay/sync").await.unwrap_err();

        assert!(matches!(
            err,
            BroadcastHttpClientError::StatusCode(http::StatusCode::SERVICE_UNAVAILABLE)
        ));
        assert_eq!(mock.calls.load(Ordering::SeqCst), MAX_TRANSIENT_RETRIES + 1);
    }
}
