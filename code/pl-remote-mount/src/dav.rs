//! A single, revocable, read-only view. Never interpret remote paths on the host.
use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use bytes::{Buf, Bytes};
use dav_server::{DavHandler, davpath::DavPath, fs::*};
use futures::{StreamExt, TryStreamExt, stream};
use pl_remote_helper::{
    Executor, TargetPath,
    fs::{
        Metadata,
        transfer::{FileVersion, ReadRange},
    },
};
use std::{
    io::SeekFrom,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::{io::AsyncReadExt, net::TcpListener, sync::Semaphore};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct View {
    executor: Executor,
    root: TargetPath,
    authorized: super::Authority,
    stop: CancellationToken,
}

#[derive(Debug, Clone)]
struct Info(Metadata);

impl DavMetaData for Info {
    fn len(&self) -> u64 {
        self.0.len
    }
    fn is_symlink(&self) -> bool {
        false
    }
    fn is_dir(&self) -> bool {
        self.0.is_dir
    }
    fn modified(&self) -> FsResult<SystemTime> {
        self.0
            .modified_at
            .and_then(|time| u64::try_from(time).ok())
            .and_then(|secs| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs)))
            .ok_or(FsError::NotImplemented)
    }
}

impl View {
    async fn lookup(&self, name: &str) -> FsResult<(TargetPath, Info)> {
        if self.stop.is_cancelled() || self.executor.is_closed() || !(self.authorized)() {
            return Err(FsError::Forbidden);
        }
        let fs = self.executor.fs();
        let mut path = self.root.clone();
        for part in name
            .trim_matches('/')
            .split('/')
            .filter(|part| !part.is_empty())
        {
            if !super::component(part) {
                return Err(FsError::Forbidden);
            }
            path = self
                .executor
                .join_path(&path, part)
                .map_err(|_| FsError::Forbidden)?;
            if fs
                .symlink_metadata(&path)
                .await
                .map_err(|_| FsError::GeneralFailure)?
                .ok_or(FsError::NotFound)?
                .is_symlink
            {
                return Err(FsError::Forbidden);
            }
        }
        let actual = fs
            .canonicalize(&path)
            .await
            .map_err(|_| FsError::GeneralFailure)?;
        if path != actual {
            return Err(FsError::Forbidden);
        }
        let info = fs
            .symlink_metadata(&path)
            .await
            .map_err(|_| FsError::GeneralFailure)?
            .ok_or(FsError::NotFound)?;
        if info.is_symlink || !(info.is_file || info.is_dir) {
            return Err(FsError::Forbidden);
        }
        Ok((path, Info(info)))
    }
}

fn name(path: &DavPath) -> FsResult<&str> {
    std::str::from_utf8(path.as_bytes()).map_err(|_| FsError::Forbidden)
}

struct Entry(String, Info);
impl DavDirEntry for Entry {
    fn name(&self) -> Vec<u8> {
        self.0.as_bytes().to_vec()
    }
    fn metadata(&self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        Box::pin(async move { Ok(Box::new(self.1.clone()) as _) })
    }
}

impl DavFileSystem for View {
    fn metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        Box::pin(async move { Ok(Box::new(self.lookup(name(path)?).await?.1) as _) })
    }
    fn symlink_metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        DavFileSystem::metadata(self, path)
    }
    fn read_dir<'a>(
        &'a self,
        path: &'a DavPath,
        _: ReadDirMeta,
    ) -> FsFuture<'a, FsStream<Box<dyn DavDirEntry>>> {
        Box::pin(async move {
            let parent = name(path)?.trim_end_matches('/').to_string();
            let (dir, _) = self.lookup(&parent).await?;
            let reader = self
                .executor
                .fs()
                .read_dir(&dir)
                .await
                .map_err(|_| FsError::GeneralFailure)?;
            let view = self.clone();
            // DirectoryEntry carries only the name and kind. Overlap a bounded
            // number of metadata requests without collecting the whole folder.
            let entries = stream::try_unfold(reader, |mut reader| async move {
                while let Some(entry) = reader.next().await.map_err(|_| FsError::GeneralFailure)? {
                    if !entry.is_symlink
                        && super::component(&entry.name)
                        && (entry.is_dir || entry.is_file)
                    {
                        return Ok::<_, FsError>(Some((entry.name, reader)));
                    }
                }
                Ok(None)
            })
            .map(move |entry| {
                let view = view.clone();
                let parent = parent.clone();
                async move {
                    let name = entry?;
                    match view.lookup(&format!("{parent}/{name}")).await {
                        Ok((_, info)) => {
                            Ok(Some(Box::new(Entry(name, info)) as Box<dyn DavDirEntry>))
                        }
                        Err(FsError::NotFound) => Ok(None),
                        Err(error) => Err(error),
                    }
                }
            })
            .buffered(4)
            .try_filter_map(|entry| async move { Ok(entry) });
            Ok(Box::pin(entries) as FsStream<Box<dyn DavDirEntry>>)
        })
    }
    fn open<'a>(&'a self, path: &'a DavPath, opt: OpenOptions) -> FsFuture<'a, Box<dyn DavFile>> {
        Box::pin(async move {
            if !opt.read || opt.write || opt.append || opt.truncate || opt.create || opt.create_new
            {
                return Err(FsError::Forbidden);
            }
            let rel = name(path)?.to_owned();
            let (_, info) = self.lookup(&rel).await?;
            if info.is_dir() {
                return Err(FsError::Forbidden);
            }
            Ok(Box::new(Reader {
                view: self.clone(),
                rel,
                info,
                version: None,
                pos: 0,
                buffer: Bytes::new(),
            }) as _)
        })
    }
}

struct Reader {
    view: View,
    rel: String,
    info: Info,
    version: Option<FileVersion>,
    pos: u64,
    buffer: Bytes,
}
impl std::fmt::Debug for Reader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WorkspaceReader")
    }
}

impl DavFile for Reader {
    fn metadata(&mut self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        Box::pin(async move { Ok(Box::new(self.info.clone()) as _) })
    }
    fn write_buf(&mut self, _: Box<dyn Buf + Send>) -> FsFuture<'_, ()> {
        Box::pin(async { Err(FsError::Forbidden) })
    }
    fn write_bytes(&mut self, _: Bytes) -> FsFuture<'_, ()> {
        Box::pin(async { Err(FsError::Forbidden) })
    }
    fn flush(&mut self) -> FsFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn seek(&mut self, from: SeekFrom) -> FsFuture<'_, u64> {
        Box::pin(async move {
            self.pos = match from {
                SeekFrom::Start(pos) => Some(pos),
                SeekFrom::Current(offset) => self.pos.checked_add_signed(offset),
                SeekFrom::End(offset) => self.info.len().checked_add_signed(offset),
            }
            .ok_or(FsError::Forbidden)?;
            self.buffer = Bytes::new();
            Ok(self.pos)
        })
    }
    fn read_bytes(&mut self, count: usize) -> FsFuture<'_, Bytes> {
        Box::pin(async move {
            if self.view.stop.is_cancelled()
                || self.view.executor.is_closed()
                || !(self.view.authorized)()
            {
                return Err(FsError::Forbidden);
            }
            if count == 0 || self.pos >= self.info.len() {
                return Ok(Bytes::new());
            }
            if self.buffer.is_empty() {
                let (path, current) = self.view.lookup(&self.rel).await?;
                if current.0.modified_at != self.info.0.modified_at
                    || current.len() != self.info.len()
                {
                    return Err(FsError::GeneralFailure);
                }
                let length = (self.info.len() - self.pos).min(512 * 1024);
                let mut range = self
                    .view
                    .executor
                    .fs()
                    .read_range(ReadRange {
                        path: path.as_str().into(),
                        expected_version: self.version.clone(),
                        offset: self.pos,
                        length,
                    })
                    .await
                    .map_err(|_| FsError::GeneralFailure)?;
                self.version = Some(range.version);
                let mut data = Vec::with_capacity(length as usize);
                range
                    .reader
                    .read_to_end(&mut data)
                    .await
                    .map_err(|_| FsError::GeneralFailure)?;
                if data.len() as u64 != length {
                    return Err(FsError::GeneralFailure);
                }
                self.buffer = data.into();
            }
            let bytes = self.buffer.split_to(count.min(self.buffer.len()));
            self.pos += bytes.len() as u64;
            Ok(bytes)
        })
    }
}

struct Service {
    authorized: super::Authority,
    auth: String,
    handler: DavHandler,
    slots: Arc<Semaphore>,
    stop: CancellationToken,
}

async fn dispatch(State(service): State<Arc<Service>>, req: Request) -> Response {
    if req
        .headers()
        .get(header::AUTHORIZATION)
        .map(|h| h.as_bytes())
        != Some(service.auth.as_bytes())
        || req.headers().contains_key(header::ORIGIN)
        || service.stop.is_cancelled()
        || !(service.authorized)()
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    match req.method().as_str() {
        "GET" | "HEAD" | "OPTIONS" => {}
        "PROPFIND"
            if req
                .headers()
                .get("depth")
                .is_some_and(|v| v == "0" || v == "1") => {}
        _ => return StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
    let Ok(slot) = service.slots.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let response = tokio::select! {
        _=service.stop.cancelled()=>return StatusCode::GONE.into_response(),
        response=service.handler.handle(req)=>response
    };
    let (parts, body) = response.into_parts();
    let stream = Body::new(body).into_data_stream();
    let stream = futures::StreamExt::take_until(stream, service.stop.clone().cancelled_owned());
    let stream = futures::StreamExt::map(stream, move |chunk| {
        let _keep = &slot;
        chunk
    });
    Response::from_parts(parts, Body::from_stream(stream))
}

pub(super) struct Server {
    pub url: String,
    pub token: String,
    task: tokio::task::JoinHandle<()>,
    stop: CancellationToken,
}
impl Server {
    pub async fn start(
        executor: Executor,
        root: TargetPath,
        stop: CancellationToken,
        authorized: super::Authority,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let url = format!("http://{}/", listener.local_addr()?);
        let token = uuid::Uuid::new_v4().simple().to_string();
        let handler = DavHandler::builder()
            .filesystem(Box::new(View {
                executor,
                root,
                authorized: authorized.clone(),
                stop: stop.clone(),
            }))
            .autoindex(false)
            .build_handler();
        let app = Router::new()
            .fallback(dispatch)
            .with_state(Arc::new(Service {
                authorized,
                auth: format!("Bearer {token}"),
                handler,
                slots: Arc::new(Semaphore::new(4)),
                stop: stop.clone(),
            }));
        let cancelled = stop.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(cancelled.cancelled_owned())
                .await;
        });
        Ok(Self {
            url,
            token,
            task,
            stop,
        })
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.cancel();
        self.task.abort()
    }
}
