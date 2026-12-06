//! Builds launched on this machine and distributed by the Master (Phase
//! 4c). `fusion build` finds this Worker's socket and sends each unit to
//! it; the Worker relays the unit to the Master over its own mTLS
//! connection, so nothing new has to be found, opened or trusted. The
//! Master accepts it only from nodes allowed with `fusion nodes
//! allow-build`. What the Master places "here" is compiled by `fusion cc`
//! on this machine; whatever cannot be relayed is compiled here too.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use fusion_build::{cache::Cache, calibration, toolchain};
use fusion_network::protocol;
use fusion_proto::v1::{
    CompileHere, PlaceMessage, PlaceReply, PlaceRequest, ToolchainRequest, ToolchainUpload,
    UnitRequest, UnitResult,
    build_service_server::{BuildService, BuildServiceServer},
    place_message, place_reply,
    remote_build_service_client::RemoteBuildServiceClient,
};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tonic::{Request, Response, Status, Streaming, transport::Channel};

/// The socket `fusion build` looks for in the Worker's data directory. Not
/// `build.sock`: a Master on the same machine may share the directory.
pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("worker-build.sock")
}

const CHUNK_BYTES: usize = 1 << 20;

/// A compiler of this machine, packed and timed.
#[derive(Clone, Debug)]
struct Prepared {
    toolchain_id: String,
    local_seconds: f64,
}

#[derive(Default)]
struct Link {
    channel: Option<Channel>,
    /// Packages the Master of this connection is known to have.
    on_master: HashSet<String>,
    /// A refusal from the Master was already shown for this connection.
    refusal_shown: bool,
}

struct Inner {
    data_dir: PathBuf,
    link: Mutex<Link>,
    /// Per compiler identity (packing is slow and its result does not
    /// change; a compiler that cannot be packed stays so).
    prepared: tokio::sync::Mutex<HashMap<String, Result<Prepared, String>>>,
    /// Held while a package is checked or sent, so that the units of a
    /// starting build send it once.
    upload: tokio::sync::Mutex<()>,
}

/// Relays builds to the Master while the Worker is connected.
#[derive(Clone)]
pub(crate) struct Relay(Arc<Inner>);

impl Relay {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self(Arc::new(Inner {
            data_dir,
            link: Mutex::new(Link::default()),
            prepared: tokio::sync::Mutex::new(HashMap::new()),
            upload: tokio::sync::Mutex::new(()),
        }))
    }

    /// The Worker reached its Master over `channel`.
    pub(crate) fn connected(&self, channel: Channel) {
        *self.0.link.lock().expect("link lock") = Link {
            channel: Some(channel),
            ..Link::default()
        };
    }

    /// The connection ended: units are compiled here until it is back.
    pub(crate) fn disconnected(&self) {
        *self.0.link.lock().expect("link lock") = Link::default();
    }

    fn channel(&self) -> Option<Channel> {
        self.0.link.lock().expect("link lock").channel.clone()
    }

    /// Shows a refusal from the Master once per connection, on the
    /// Worker's output: `fusion cc` compiles here without a word.
    fn show_refusal(&self, reason: &str) {
        let first = {
            let mut link = self.0.link.lock().expect("link lock");
            !std::mem::replace(&mut link.refusal_shown, true)
        };
        if first {
            say!("A build on this machine compiles only here: {reason}");
        }
    }

    /// Packs and times a compiler of this machine, once.
    async fn prepare(&self, compiler: &str, identity: &str) -> Result<Prepared, String> {
        let mut prepared = self.0.prepared.lock().await;
        if let Some(known) = prepared.get(identity) {
            return known.clone();
        }
        let data_dir = self.0.data_dir.clone();
        let compiler = PathBuf::from(compiler);
        let wanted = identity.to_owned();
        let packing = tokio::task::spawn_blocking(move || -> anyhow::Result<Prepared> {
            let real = std::fs::canonicalize(&compiler)?;
            anyhow::ensure!(
                fusion_build::compiler::identity_uncached(&real)? == wanted,
                "the compiler changed while the build started"
            );
            let store = data_dir.join("build-toolchains");
            let toolchain_id = match toolchain::find_by_identity(&store, &wanted)? {
                Some(id) => id,
                None => {
                    say!("Packing {} for builds through the Master…", real.display());
                    let package = toolchain::pack(&real)?;
                    toolchain::store(&package, &store)?;
                    package.id
                }
            };
            let cache = Cache::open(data_dir.join("calibration"));
            let local_seconds = calibration::local(&cache, &real, &wanted)?;
            Ok(Prepared {
                toolchain_id,
                local_seconds,
            })
        })
        .await;
        match packing {
            Ok(result) => {
                let result = result.map_err(|error| format!("{error:#}"));
                prepared.insert(identity.to_owned(), result.clone());
                result
            }
            // A crash of the packing task is not a lasting answer.
            Err(error) => Err(error.to_string()),
        }
    }

    /// Makes sure the Master has the package, sending it if not.
    async fn ensure_on_master(&self, channel: &Channel, id: &str) -> Result<(), String> {
        let _upload = self.0.upload.lock().await;
        if self
            .0
            .link
            .lock()
            .expect("link lock")
            .on_master
            .contains(id)
        {
            return Ok(());
        }
        let mut client = RemoteBuildServiceClient::new(channel.clone())
            .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
            .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES);
        let stored = client
            .has_toolchain(ToolchainRequest {
                toolchain_id: id.to_owned(),
            })
            .await
            .map_err(|status| self.describe(&status))?
            .into_inner()
            .stored;
        if !stored {
            let path = self
                .0
                .data_dir
                .join("build-toolchains")
                .join(format!("{id}.ftc"));
            let data = Arc::new(
                tokio::fs::read(&path)
                    .await
                    .map_err(|error| format!("reading {}: {error}", path.display()))?,
            );
            say!(
                "Sending compiler package {} to the Master ({:.1} MB)…",
                id.get(..12).unwrap_or(id),
                data.len() as f64 / 1e6
            );
            let count = data.len().div_ceil(CHUNK_BYTES).max(1);
            let id_first = id.to_owned();
            let chunks = tokio_stream::iter((0..count).map(move |index| {
                let start = index * CHUNK_BYTES;
                let end = (start + CHUNK_BYTES).min(data.len());
                ToolchainUpload {
                    toolchain_id: if index == 0 {
                        id_first.clone()
                    } else {
                        String::new()
                    },
                    data: data[start..end].to_vec(),
                }
            }));
            client
                .upload_toolchain(chunks)
                .await
                .map_err(|status| self.describe(&status))?;
        }
        self.0
            .link
            .lock()
            .expect("link lock")
            .on_master
            .insert(id.to_owned());
        Ok(())
    }

    /// A Master error as a reason to compile here; refusals are shown.
    fn describe(&self, status: &Status) -> String {
        let reason = match status.code() {
            tonic::Code::Unimplemented => {
                "the Master runs a Fusion without builds from other nodes".to_owned()
            }
            _ => status.message().to_owned(),
        };
        if matches!(
            status.code(),
            tonic::Code::PermissionDenied | tonic::Code::Unimplemented
        ) {
            self.show_refusal(&reason);
        }
        reason
    }

    /// Relays one unit. `Err` (a reason to compile here) only before the
    /// client got anything from the Master.
    async fn relay(
        &self,
        mut request: PlaceRequest,
        inbound: Streaming<PlaceMessage>,
        out: &mpsc::Sender<Result<PlaceReply, Status>>,
    ) -> Result<(), String> {
        let channel = self
            .channel()
            .ok_or_else(|| "this Worker is not connected to its Master".to_owned())?;
        let prepared = self
            .prepare(&request.compiler, &request.compiler_identity)
            .await?;
        self.ensure_on_master(&channel, &prepared.toolchain_id)
            .await?;
        request.toolchain_id = prepared.toolchain_id;
        request.local_seconds = prepared.local_seconds;
        request.local_slots = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .try_into()
            .unwrap_or(u32::MAX);
        let first = PlaceMessage {
            kind: Some(place_message::Kind::Request(request)),
        };
        // What the client sends next (its LocalDone) follows the unit; a
        // broken client stream simply ends it.
        let outbound = tokio_stream::once(first).chain(inbound.map_while(Result::ok));
        let mut client = RemoteBuildServiceClient::new(channel)
            .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
            .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES);
        let mut replies = client
            .place(outbound)
            .await
            .map_err(|status| self.describe(&status))?
            .into_inner();
        let mut answered = false;
        loop {
            tokio::select! {
                reply = replies.message() => match reply {
                    Ok(Some(reply)) => {
                        answered = true;
                        if out.send(Ok(reply)).await.is_err() {
                            return Ok(());
                        }
                    }
                    Ok(None) => return Ok(()),
                    Err(status) if !answered => return Err(self.describe(&status)),
                    Err(status) => {
                        let _ = out.send(Err(status)).await;
                        return Ok(());
                    }
                },
                // `fusion cc` went away: dropping the call tells the Master.
                () = out.closed() => return Ok(()),
            }
        }
    }
}

#[tonic::async_trait]
impl BuildService for Relay {
    async fn compile_unit(
        &self,
        _request: Request<UnitRequest>,
    ) -> Result<Response<UnitResult>, Status> {
        Err(Status::unimplemented(
            "single units are compiled from the Master (fusion unit compile)",
        ))
    }

    type PlaceStream = tokio_stream::wrappers::ReceiverStream<Result<PlaceReply, Status>>;

    async fn place(
        &self,
        request: Request<Streaming<PlaceMessage>>,
    ) -> Result<Response<Self::PlaceStream>, Status> {
        let mut inbound = request.into_inner();
        let first = inbound
            .message()
            .await?
            .ok_or_else(|| Status::invalid_argument("no unit"))?;
        let Some(place_message::Kind::Request(request)) = first.kind else {
            return Err(Status::invalid_argument(
                "the first message must be the unit",
            ));
        };
        let (out, replies) = mpsc::channel(2);
        let relay = self.clone();
        tokio::spawn(async move {
            if let Err(reason) = relay.relay(request, inbound, &out).await {
                let here = PlaceReply {
                    kind: Some(place_reply::Kind::Here(CompileHere { reason })),
                };
                let _ = out.send(Ok(here)).await;
            }
        });
        Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
            replies,
        )))
    }
}

/// Removes the socket when the Worker stops.
pub(crate) struct SocketGuard(PathBuf);

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Opens the socket (only this user can use it) and serves it in the
/// background. Without it the Worker runs as before; builds compile here.
pub(crate) fn start(relay: Relay) -> Option<(tokio::task::JoinHandle<()>, SocketGuard)> {
    let path = socket_path(&relay.0.data_dir);
    if std::os::unix::net::UnixStream::connect(&path).is_ok() {
        say_err!(
            "WARNING: another Worker serves builds on {}; this one does not.",
            path.display()
        );
        return None;
    }
    // Private from the start; replaces a socket left by a Worker that did
    // not stop cleanly.
    let listener = match fusion_build::socket::bind_private(&path) {
        Ok(listener) => listener,
        Err(error) => {
            say_err!(
                "WARNING: builds from this machine cannot use the Master: cannot create {}: {error}",
                path.display()
            );
            return None;
        }
    };
    let guard = SocketGuard(path);
    let task = tokio::spawn(async move {
        let result = tonic::transport::Server::builder()
            .add_service(
                BuildServiceServer::new(relay)
                    .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
                    .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES),
            )
            .serve_with_incoming(tokio_stream::wrappers::UnixListenerStream::new(listener))
            .await;
        if let Err(error) = result {
            say_err!("Builds from this machine stopped using the Master: {error}");
        }
    });
    Some((task, guard))
}
