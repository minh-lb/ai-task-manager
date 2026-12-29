use atm_infrastructure::pi_rpc::{PiSession, PromptResult, RpcError, ShutdownProof};
use std::time::Duration;
use tokio::process::Command;

const FIXTURE: &str = r#"
import json,sys
mode=sys.argv[1]
def emit(obj):
    raw=json.dumps(obj,ensure_ascii=False)+'\r\n'
    sys.stdout.write(raw[:8]);sys.stdout.flush()
    sys.stdout.write(raw[8:]);sys.stdout.flush()
def response(c,data):
    emit(dict(type='response',id=c['id'],command=c['type'],success=True,data=data))
for line in sys.stdin:
    c=json.loads(line)
    if c['type']=='get_state':
        response(c,dict(isStreaming=False,isCompacting=False,pendingMessageCount=0,model=dict(id='fixture',provider='fixture')))
    elif c['type']=='prompt':
        if mode=='bad_id':
            emit(dict(type='response',id='foreign',command='prompt',success=True,data=dict(disposition='started')))
        elif mode=='bad_command':
            emit(dict(type='response',id=c['id'],command='abort',success=True,data=dict(disposition='started')))
        elif mode=='partial':
            sys.stdout.write('{"type":"event"');sys.stdout.flush();sys.exit(0)
        elif mode=='invalid_object':
            sys.stdout.write('[]\n');sys.stdout.flush()
        elif mode=='huge':
            sys.stdout.write('x'*1048577);sys.stdout.flush()
        elif mode=='exit':
            sys.exit(3)
        else:
            response(c,dict(disposition='started'))
            sys.stderr.write('{"type":"agent_settled"}\n'+'x'*100000);sys.stderr.flush()
            emit(dict(type='agent_end',messages=[]))
            if mode=='never_settle': continue
            emit(dict(type='message_end',message=dict(role='assistant',stopReason='error' if mode=='failed' else 'stop',content=[])))
            emit(dict(type='agent_settled',aborted=mode=='aborted'))
    elif c['type']=='get_last_assistant_text':
        response(c,dict(text='a\u2028b'))
    elif c['type']=='abort':
        response(c,{})
        emit(dict(type='agent_settled',aborted=False))
"#;

fn child(mode: &str) -> Command {
    let mut cmd = Command::new("python3");
    cmd.args(["-u", "-c", FIXTURE, mode]);
    cmd
}
async fn start(mode: &str) -> PiSession {
    let mut s = PiSession::spawn_trusted(child(mode)).unwrap();
    s.handshake("fixture", "fixture", Duration::from_secs(5))
        .await
        .unwrap();
    s
}
#[tokio::test]
async fn start_ack_is_not_completion_and_stderr_is_not_protocol() {
    let mut s = start("success").await;
    let result = s.prompt("fixture", Duration::from_secs(5)).await.unwrap();
    assert_eq!(result, PromptResult::Completed("a\u{2028}b".into()));
    assert_eq!(
        s.shutdown(Duration::from_secs(3)).await,
        ShutdownProof::Stopped
    );
    let mut s = start("never_settle").await;
    assert_eq!(
        s.prompt("fixture", Duration::from_millis(500))
            .await
            .unwrap_err(),
        RpcError::Timeout
    );
    assert_eq!(
        s.shutdown(Duration::from_secs(3)).await,
        ShutdownProof::Stopped
    );
}
#[tokio::test]
async fn invalid_correlation_frame_or_exit_fails_closed() {
    for (mode, error) in [
        ("bad_id", RpcError::Protocol),
        ("bad_command", RpcError::Protocol),
        ("partial", RpcError::Protocol),
        ("invalid_object", RpcError::Protocol),
        ("failed", RpcError::AgentFailed),
        ("aborted", RpcError::AgentFailed),
        ("huge", RpcError::FrameLimit),
        ("exit", RpcError::UnexpectedExit),
    ] {
        let mut s = start(mode).await;
        assert_eq!(
            s.prompt("fixture", Duration::from_secs(5))
                .await
                .unwrap_err(),
            error
        );
        assert_eq!(
            s.shutdown(Duration::from_secs(3)).await,
            ShutdownProof::Stopped
        );
    }
}

#[tokio::test]
async fn refuses_unverified_model_and_oversize_input() {
    let mut s = PiSession::spawn_trusted(child("success")).unwrap();
    assert_eq!(
        s.prompt("fixture", Duration::from_secs(3))
            .await
            .unwrap_err(),
        RpcError::Protocol
    );
    assert_eq!(
        s.handshake("other", "fixture", Duration::from_secs(3))
            .await
            .unwrap_err(),
        RpcError::Protocol
    );
    assert_eq!(
        s.shutdown(Duration::from_secs(3)).await,
        ShutdownProof::Stopped
    );
    let mut s = start("success").await;
    assert_eq!(
        s.prompt(&"x".repeat(1024 * 1024), Duration::from_secs(3))
            .await
            .unwrap_err(),
        RpcError::FrameLimit
    );
    assert_eq!(
        s.shutdown(Duration::from_secs(3)).await,
        ShutdownProof::Stopped
    );
}
