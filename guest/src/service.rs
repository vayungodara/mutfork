//! The agent as a guest service: init's protocol, and mutfork's own beside it.

use std::io;
use std::time::Duration;

use tokio::net::UnixListener;
use tokio_stream::wrappers::UnixListenerStream;
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use crate::agent::{Agent, Command, Event, Exited, Next, Refused};
use crate::proto::agent as api;
use crate::proto::agent::agent_server::{Agent as AgentService, AgentServer};
use crate::proto::init::guest_server::{Guest, GuestServer};
use crate::proto::init::{ConfigureAnswer, ConfigureRequest, Hook, HookAnswer, HookRequest};

/// Serves both protocols on init's socket, and the tests on theirs.
///
/// # Errors
///
/// Fails when a socket does.
pub async fn serve(agent: Agent, init: UnixListener, tests: UnixListener) -> io::Result<()> {
    let served = Server::builder()
        .add_service(GuestServer::new(agent.clone()))
        .add_service(AgentServer::new(agent.clone()))
        .serve_with_incoming(UnixListenerStream::new(init));
    tokio::select! {
        served = served => served.map_err(io::Error::other),
        answered = agent.answer_tests(tests) => answered,
    }
}

#[tonic::async_trait]
impl Guest for Agent {
    async fn configure(
        &self,
        request: Request<ConfigureRequest>,
    ) -> Result<Response<ConfigureAnswer>, Status> {
        Agent::configure(self, request.into_inner().machine);
        Ok(Response::new(ConfigureAnswer { configured: true }))
    }

    async fn hook(&self, request: Request<HookRequest>) -> Result<Response<HookAnswer>, Status> {
        if request.into_inner().moment() == Hook::AfterStartFromPoint {
            self.after_start_from_point();
        }
        Ok(Response::new(HookAnswer { done: true }))
    }
}

impl From<Refused> for Status {
    fn from(refused: Refused) -> Self {
        Self::failed_precondition(refused.to_string())
    }
}

impl From<api::StartRequest> for Command {
    fn from(request: api::StartRequest) -> Self {
        Self {
            command: request.command,
            cwd: request.cwd,
            env: request.env.into_iter().collect(),
            user: Some((request.uid, request.gid)),
            hold: request.hold,
            cry: request.cry,
        }
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

impl From<Next> for api::NextAnswer {
    fn from(next: Next) -> Self {
        use api::next_answer::Event as Wire;
        let event = match next.event {
            Event::Running => Wire::Running(api::Running {}),
            Event::Reached(mutant) => Wire::Reached(mutant),
            Event::Exited(Exited { code, output }) => Wire::Exited(api::Exited { code, output }),
        };
        Self {
            event: Some(event),
            ran_ms: millis(next.ran),
            broken: next.broken,
        }
    }
}

impl From<crate::Status> for api::StatusAnswer {
    fn from(status: crate::Status) -> Self {
        Self {
            machine: status.machine,
            forks: status.forks,
            active: status.active,
            passed: status.passed,
            ran_ms: millis(status.ran),
            protocol: crate::PROTOCOL,
        }
    }
}

#[tonic::async_trait]
impl AgentService for Agent {
    async fn start(
        &self,
        request: Request<api::StartRequest>,
    ) -> Result<Response<api::StartAnswer>, Status> {
        Agent::start(self, request.into_inner().into()).await?;
        Ok(Response::new(api::StartAnswer {}))
    }

    async fn next(
        &self,
        request: Request<api::NextRequest>,
    ) -> Result<Response<api::NextAnswer>, Status> {
        let wait = Duration::from_millis(request.into_inner().wait_ms.into());
        Ok(Response::new(Agent::next(self, wait).await.into()))
    }

    async fn proceed(
        &self,
        request: Request<api::ProceedRequest>,
    ) -> Result<Response<api::ProceedAnswer>, Status> {
        Agent::proceed(self, request.into_inner().mutant)?;
        Ok(Response::new(api::ProceedAnswer {}))
    }

    async fn status(
        &self,
        _: Request<api::StatusRequest>,
    ) -> Result<Response<api::StatusAnswer>, Status> {
        Ok(Response::new(Agent::status(self).into()))
    }
}
