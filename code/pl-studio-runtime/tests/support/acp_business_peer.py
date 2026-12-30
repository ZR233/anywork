
import json, os, pathlib, socket, subprocess, sys, threading, time
import urllib.request
root = pathlib.Path(os.environ['ACP_FIXTURE_ROOT'])
pid = os.getpid()
pid_file = root / f'pid-{pid}.tmp'
pid_file.write_text(str(pid))
pid_file.replace(root / 'pid')
with (root / 'spawns').open('a') as log:
    log.write(str(os.getpid()) + '\n')
(root / 'process-cwd').write_text(os.getcwd())
next_session = 0
next_probe = 0
probe_sessions = set()
stdio_endpoints = set()
stdio_capabilities = set()
stdio_sessions = 0
permission_prompts = {}
mcp_sessions = {}
mcp_stdio_processes = {}
config_formats = {}
config_styles = {}
delegation_choices = {}
gated_prompts = {}
gated_prompt_lock = threading.Lock()
guest_configs = {'child-config', 'child-config-mismatch', 'child-config-overwrite',
                 'child-config-gated'}
delegation_modes = {'delegation-model', 'delegation-model-drift', 'delegation-model-gated',
                    'delegation-model-new-effort', 'delegation-model-no-effort'}

def format_config(current):
    return [{'id':'format','name':'Output format','type':'select',
        'currentValue':current,'options':[{'value':'plain','name':'Plain'}, {'value':'json','name':'JSON'}]}]

emit_lock = threading.Lock()
def emit(value):
    with emit_lock:
        sys.stdout.write(json.dumps(value) + '\n')
        sys.stdout.flush()
def update(sid, text):
    emit({'jsonrpc':'2.0','method':'session/update','params':{
        'sessionId':sid,'update':{'sessionUpdate':'agent_message_chunk','content':{'type':'text','text':text}}}})
def title_update(sid, fields):
    emit({'jsonrpc':'2.0','method':'session/update','params':{
        'sessionId':sid,'update':{'sessionUpdate':'session_info_update', **fields}}})
def interaction_echo(sid):
    for notification in json.loads((root / 'interaction-echo.json').read_text()):
        emit({'jsonrpc':'2.0','method':'session/update','params':{
            'sessionId':sid, **notification}})

def child_config(sid):
    return format_config(config_formats[sid]) + [
        {'id':'explain', 'name':'Explain', 'type':'boolean', 'currentValue':config_styles[sid]}]

def delegation_config(sid, mode, probe=False):
    model, effort = delegation_choices.setdefault(
        sid, ('gemini-helium' if probe else 'alternate', 'shallow'))
    deep = mode != 'delegation-model-drift' or probe or model == 'alternate'
    values = ['shallow', 'deep'] if deep else ['shallow']
    options = [
        {'id':'engine-choice', 'name':'Engine', 'category':'model', 'type':'select',
         'currentValue':model, 'options':[
             {'value':'gemini-helium', 'name':'Synthetic Helium'},
             {'value':'alternate', 'name':'Alternate'}]},
        {'id':'depth-choice', 'name':'Depth', 'category':'thought_level', 'type':'select',
         'currentValue':effort, 'options':[{'value':v, 'name':v.title()} for v in values]},
    ]
    if mode == 'delegation-model-no-effort' or (
            mode == 'delegation-model-new-effort' and (probe or model != 'gemini-helium')):
        return options[:1]
    return options

def gate_signal(file, sid):
    # The runner decides exactly when the original peer reply can proceed. EOF
    # from a failed test also releases the peer worker without inventing a reply.
    port = int((root / file).read_text())
    with socket.create_connection(('127.0.0.1', port), timeout=20) as gate:
        gate.sendall((sid + '\n').encode())
        return gate.recv(1)

def gated_reply(file, sid, rid, result, is_error=False):
    if gate_signal(file, sid) == b'1':
        emit({'jsonrpc':'2.0','id':rid,'error' if is_error else 'result':result})

def release_prompt(sid, stop_reason, answer='actual answer'):
    with gated_prompt_lock:
        rid = gated_prompts.pop(sid, None)
    if rid is not None:
        if stop_reason == 'end_turn':
            update(sid, answer)
        emit({'jsonrpc':'2.0','id':rid,'result':{'stopReason':stop_reason}})

def gated_prompt(sid):
    signal = gate_signal('prompt-gate-port', sid)
    if signal == b'x':
        os._exit(86)  # Original request observed; no response ever reached Studio.
    if signal == b'1':
        release_prompt(sid, 'end_turn')
    if signal == b's':
        release_prompt(sid, 'end_turn', json.dumps({
            'summary': 'actual answer', 'findings': [{'issue': 'entry', 'evidence': 'file:7'}],
            'unverified': []}))
    if signal == b'c':
        release_prompt(sid, 'cancelled')

def http_mcp_request(server):
    headers = {entry['name']: entry['value'] for entry in server['headers']}
    headers.update({'Content-Type': 'application/json', 'Accept': 'application/json, text/event-stream'})

    def request(method, params=None, request_id=None):
        body = {'jsonrpc': '2.0', 'method': method}
        if params is not None:
            body['params'] = params
        if request_id is not None:
            body['id'] = request_id
        req = urllib.request.Request(server['url'], json.dumps(body).encode(), headers)
        with urllib.request.urlopen(req, timeout=15) as response:
            if session_id := response.headers.get('mcp-session-id'):
                headers['mcp-session-id'] = session_id
            if request_id is None:
                return None
            if response.headers.get_content_type() == 'text/event-stream':
                for line in response:
                    if not line.startswith(b'data:') or not line[5:].strip():
                        continue
                    message = json.loads(line[5:])
                    if message.get('id') == request_id:
                        result = message
                        break
                else:
                    raise AssertionError(f'Missing MCP response for {method}')
            else:
                result = json.load(response)
            assert result['id'] == request_id and 'error' not in result, method
            return result['result']

    return request

def initialize_mcp(request):
    request('initialize', {'protocolVersion': '2025-03-26', 'capabilities': {},
                           'clientInfo': {'name': 'acp-program-fixture', 'version': '1'}}, 1)
    request('notifications/initialized')

def run_mcp_program(server):
    request = http_mcp_request(server)
    initialize_mcp(request)
    receipt = request('tools/call', {'name': 'anywork_run_code', 'arguments': {
        'input': "return 'ACP original Program result'",
        'clientRequestId': 'first-acp-program',
    }}, 2)
    assert not receipt.get('isError'), 'Host MCP rejected the Program'
    result = receipt['structuredContent']
    assert result['reason'] == 'conditionMet' and result['status'] == 'succeeded', result
    assert result['result']['data']['output'] == 'ACP original Program result', result
    task_id = result['id']
    events = result['events']
    assert len(events) == 1 and events[0]['type'] == 'task_completed', events
    assert events[0]['id'] == task_id and events[0]['status'] == 'succeeded', events
    return task_id

def launch_stdio_mcp(server):
    env = os.environ.copy()
    env.update((item['name'], item['value']) for item in server['env'])
    return subprocess.Popen([server['command'], *server['args']], env=env,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.DEVNULL, text=True)

def with_collaboration_mcp(sid, server, action):
    if server.get('type') == 'http':
        request = http_mcp_request(server)
        initialize_mcp(request)
        return action(request)

    child = mcp_stdio_processes.pop(sid)

    def request(method, params=None, request_id=None):
        body = {'jsonrpc': '2.0', 'method': method}
        if params is not None:
            body['params'] = params
        if request_id is not None:
            body['id'] = request_id
        child.stdin.write(json.dumps(body) + '\n')
        child.stdin.flush()
        if request_id is not None:
            for line in child.stdout:
                message = json.loads(line)
                if message.get('id') == request_id:
                    assert 'error' not in message, method
                    return message['result']
            raise AssertionError(f'Missing stdio MCP response for {method}')

    try:
        initialize_mcp(request)
        result = action(request)
        child.stdin.close()
        assert child.wait(timeout=10) == 0, 'stdio Host MCP did not exit cleanly on EOF'
        with (root / 'stdio-joined.jsonl').open('a') as log:
            log.write(json.dumps({'sessionId': sid, 'pid': child.pid}) + '\n')
        return result
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
        child.stdout.close()
        child.stdin.close()

def collaboration_tool(request):
    next_id = 1

    def call(name, arguments):
        nonlocal next_id
        next_id += 1
        result = request('tools/call', {'name': name, 'arguments': arguments}, next_id)
        assert not result.get('isError'), name
        return result['structuredContent']

    return call

def program_output(result):
    assert result['status'] == 'succeeded', 'collaboration Program did not succeed'
    return json.loads(result['result']['data']['output'])

def is_child_report(event):
    # Program completion shares the Inbox's Report message kind, but is a
    # task_completed event, not a child terminal message.
    return event.get('type') == 'message' and event.get('messageKind') == 'report'

def collaboration_root(request):
    call = collaboration_tool(request)
    spawn = '''
local acp = tools.spawn_agent{
    profileId="acp-child", taskSummary="ACP report", message="collaboration-acp-child"
}
local native = tools.spawn_agent{
    profileId="host-mcp-native", taskSummary="Native report", message="collaboration-native-child"
}
return json.encode({acp, native})
'''
    offered = call('anywork_run_code', {'input': spawn, 'clientRequestId': 'collaboration-spawn',
                                       'timeoutMs': 10000})
    receipts = program_output(offered)
    assert [receipt['backend'] for receipt in receipts] == ['acp', 'native']
    refs = [receipt['runRef'] for receipt in receipts]
    assert len(set(refs)) == 2 and refs[0].startswith('run.acp.v1.')
    assert all(receipt['messageAccepted'] and 'observationError' not in receipt for receipt in receipts)
    assert all('receiptWake' not in receipt for receipt in receipts)
    assert 'model' not in receipts[0] and 'messageSequence' not in receipts[0]
    assert 'model' in receipts[1] and 'messageSequence' in receipts[1]
    # Start without ACKing even if auto returned a ready report. The exact join
    # must replay it until we acknowledge its cursor, not count it twice.
    cursor = None
    report_events = []
    observed = {}
    for _ in range(8):
        args = {'cursor': cursor, 'runRefs': refs, 'until': 'all', 'timeoutMs': 10000}
        batch = call('anywork_wait', args)
        assert batch['reason'] != 'observationDeadline', 'exact child join timed out'
        replay = call('anywork_wait', args)
        assert (batch['events'], batch['cursor']) == (replay['events'], replay['cursor']), (
            'unacknowledged batch changed on replay'
        )
        for event in batch['events']:
            if is_child_report(event):
                report_events.append(event['messageId'])
        for item in batch.get('settledTargets', []):
            observed[item['runRef']] = item
        cursor = batch['cursor']
        if set(refs) == observed.keys() and all(
            item['reportRef'] in report_events for item in observed.values()
        ):
            break
    assert set(refs) == observed.keys(), 'child settlement missing'
    for event in offered['events']:
        if is_child_report(event):
            assert event['messageId'] in report_events, 'early report lost before ACK'
    expected = {item['reportRef'] for item in observed.values()}
    assert len(expected) == len(report_events) == 2 and set(report_events) == expected
    for item in observed.values():
        assert item['status'] == 'succeeded'
    after_ack = call('anywork_wait', {'cursor': cursor, 'runRefs': refs, 'until': 'all',
                                     'timeoutMs': 10000})
    assert after_ack['events'] == [], 'ACK reinjected a report'
    assert {item['runRef']: item for item in after_ack['settledTargets']} == observed
    evidence = []
    cursor = after_ack['cursor']
    for receipt, text in zip(receipts, ('actual answer', 'Native fixture answer')):
        report_ref = observed[receipt['runRef']]['reportRef']
        target = json.dumps(receipt['agentId'])
        reference = json.dumps(report_ref)
        read = call('anywork_run_code', {
            'input': f'return json.encode(tools.read_agent_session{{target={target},reportRef={reference}}})',
            'clientRequestId': f'read-{receipt["backend"]}', 'cursor': cursor,
        })
        detail = program_output(read)
        assert detail['status'] == 'available' and detail['reportRef'] == report_ref
        assert text in detail['content'], 'exact child report content did not match'
        assert not any(is_child_report(event) for event in read['events'])
        cursor = read['cursor']
        evidence.append({'agentId': receipt['agentId'], 'backend': receipt['backend'],
                         'runRef': receipt['runRef'], 'reportRef': report_ref,
                         'businessReportCount': report_events.count(report_ref)})
    return evidence

def collaboration_child(request):
    call = collaboration_tool(request)
    result = call('anywork_run_code', {
        'input': '''
local ok = pcall(function()
    tools.spawn_agent{
        profileId="acp-child", taskSummary="Forbidden grandchild", message="must not run"
    }
end)
return json.encode(not ok)
''',
        'clientRequestId': 'try-recursive-spawn',
    })
    assert program_output(result) is True, 'child Host MCP unexpectedly allowed spawn'

def collaboration_prompt(sid, rid, server, role):
    try:
        action = collaboration_root if role == 'root' else collaboration_child
        result = with_collaboration_mcp(sid, server, action)
        if role == 'root':
            (root / 'collaboration-closed-loop.json').write_text(json.dumps(result))
        else:
            (root / 'collaboration-child-denied').write_text(sid)
        update(sid, 'collaboration complete' if role == 'root' else 'actual answer')
        emit({'jsonrpc':'2.0','id':rid,'result':{'stopReason':'end_turn'}})
    except Exception as error:
        # Neither assertion payloads nor protocol/transport errors are safe to echo.
        # The source line is enough to locate the fixture assertion without exposing credentials.
        frame = error.__traceback__
        while frame.tb_next:
            frame = frame.tb_next
        emit({'jsonrpc':'2.0','id':rid,'error':{'code':-32603,
              'message':f'Host MCP {role} fixture failed at line {frame.tb_lineno}: {type(error).__name__}'}})

def collaboration_wait_prompt(sid, rid, server):
    def wait(request):
        call = collaboration_tool(request)
        run_ref = (root / 'wait-run-ref').read_text()
        return call('anywork_wait', {'runRefs': [run_ref], 'cursor': None, 'timeoutMs': 15000})

    try:
        response = with_collaboration_mcp(sid, server, wait)
        (root / 'wait-result.json').write_text(json.dumps(response))
        update(sid, 'wait complete')
        emit({'jsonrpc':'2.0','id':rid,'result':{'stopReason':'end_turn'}})
    except Exception as error:
        emit({'jsonrpc':'2.0','id':rid,'error':{'code':-32603,
              'message':f'Host MCP wait fixture failed: {type(error).__name__}'}})

for line in sys.stdin:
    msg=json.loads(line)
    if 'method' not in msg and msg.get('id') in permission_prompts:
        sid, prompt_id = permission_prompts.pop(msg['id'])
        (root / 'permission-outcome.json').write_text(json.dumps(msg['result']['outcome']))
        update(sid, 'actual answer')
        emit({'jsonrpc':'2.0','id':prompt_id,'result':{'stopReason':'end_turn'}})
        continue
    method=msg['method']
    with (root / 'calls').open('a') as log:
        log.write(method + '\n')
    if method.startswith('session/'):
        params = msg.get('params', {})
        probe = ((method == 'session/new' and not params.get('mcpServers', []))
                 or params.get('sessionId') in probe_sessions)
        with (root / ('probe-calls' if probe else 'business-calls')).open('a') as log:
            log.write(method + '\n')
    if 'id' not in msg:
        assert method == 'session/cancel', method
        release_prompt(msg['params']['sessionId'], 'cancelled')
        continue
    rid=msg['id']
    if method == 'initialize':
        mode=(root / 'mode').read_text()
        if mode == 'initialize-rejected':
            emit({'jsonrpc':'2.0','id':rid,'error':{'code':-32602,'message':'fixture rejected initialize'}})
            continue
        if mode == 'initialize-hold':
            (root / 'initializing').write_text('received')
            while not (root / 'release-init').exists():
                time.sleep(0.002)
            mode=(root / 'mode').read_text()
        # Ordinary lifecycle cases use HTTP so they do not require the separately
        # packaged stdio executable. Dedicated stdio cases exercise that transport.
        capabilities={'loadSession':True, 'mcpCapabilities':{'http': mode not in ['mcp-stdio', 'collaboration-stdio']}, 'sessionCapabilities':{'close':{}}}
        if mode == 'resume-only':
            capabilities['loadSession'] = False
            capabilities['sessionCapabilities']['resume'] = {}
        if mode in ['session-titles', 'probe-no-close']:
            capabilities['sessionCapabilities']['list'] = {}
        if mode == 'probe-no-close':
            capabilities['sessionCapabilities'].pop('close')
        if mode == 'composer-submit':
            capabilities['promptCapabilities'] = {'embeddedContext': True, 'image': True}
        if mode == 'agent-info-append':
            capabilities['sessionCapabilities']['systemPrompt'] = {}
        version_path=root / 'server-version'
        server_version=version_path.read_text().strip() if version_path.exists() else '1.5.2'
        result={'protocolVersion':1, 'agentCapabilities':capabilities,
                'agentInfo':{'name':'synthetic-peer','version':server_version},
                'authMethods':[{'id':'login','name':'Sign in','description':'Use the official server login'}]}
    elif method in ['session/new','session/load','session/resume']:
        mode=(root / 'mode').read_text()
        if mode == 'auth':
            emit({'jsonrpc':'2.0','id':rid,'error':{'code':-32000,'message':'Authentication required',
                  'data':{'instruction':'Use server login'}}})
            continue
        if mode == 'held-open-rejection' and method == 'session/new' and msg['params'].get('mcpServers', []):
            (root / 'opening').write_text('received')
            while not (root / 'release-rejection').exists():
                time.sleep(0.002)
            emit({'jsonrpc':'2.0','id':rid,'error':{'code':-32602,'message':'fixture rejected the held business open'}})
            continue
        if mode == 'first-open-rejected' and method == 'session/new' and msg['params'].get('mcpServers', []):
            emit({'jsonrpc':'2.0','id':rid,'error':{'code':-32602,'message':'fixture rejected business open'}})
            continue
        # Auth probes use an empty MCP list and a private cwd. Business fault modes
        # target the session with Host MCP; they must not block the account's probe.
        if method == 'session/new' and not msg['params'].get('mcpServers', []):
            next_probe += 1
            sid = 'probe-' + str(next_probe)
            probe_sessions.add(sid)
            with (root / 'sessions').open('a') as log:
                log.write(json.dumps({'id':sid, 'cwd':msg['params']['cwd'], 'mcp':False}) + '\n')
            result = {'sessionId':sid}
            if mode == 'probe-empty':
                result['configOptions'] = []
            elif mode == 'config':
                default = root / 'probe-format'
                result['configOptions'] = format_config(default.read_text() if default.exists() else 'plain')
            elif mode in delegation_modes:
                result['configOptions'] = delegation_config(sid, mode, probe=True)
            emit({'jsonrpc':'2.0','id':rid,'result':result})
            continue
        if mode in ['mcp-http', 'mcp-http-program', 'collaboration-http', 'collaboration-wait']:
            servers=msg['params'].get('mcpServers', [])
            http_servers=[server for server in servers if server.get('type') == 'http']
            valid=(len(http_servers) == 1
                   and http_servers[0].get('name') == 'anywork'
                   and http_servers[0].get('url', '').startswith('http://127.0.0.1:')
                   and http_servers[0].get('url', '').endswith('/mcp'))
            if valid:
                headers=http_servers[0].get('headers', [])
                valid=any(header.get('name', '').lower() == 'authorization'
                          and header.get('value', '').startswith('Bearer ')
                          and len(header.get('value', '')) > len('Bearer ')
                          for header in headers)
            # Persist only a safe boolean. Never write the endpoint or header values.
            (root / 'mcp-http-received').write_text('true' if valid else 'false')
            if not valid:
                emit({'jsonrpc':'2.0','id':rid,'error':{
                    'code':-32602,'message':'Expected host HTTP MCP setup was not received'}})
                continue
        if mode in ['mcp-stdio', 'collaboration-stdio']:
            servers=msg['params'].get('mcpServers', [])
            assert len(servers) == 1 and servers[0].get('name') == 'anywork'
            server=servers[0]
            env={item['name']: item['value'] for item in server['env']}
            endpoint=env['ANYWORK_HOST_IPC_ENDPOINT']
            capability=env['ANYWORK_HOST_IPC_CAPABILITY']
            assert endpoint not in stdio_endpoints and capability not in stdio_capabilities
            stdio_endpoints.add(endpoint)
            stdio_capabilities.add(capability)
            stdio_sessions += 1
            # Only safe facts and the executable path leave the synthetic peer's memory.
            (root / 'stdio-isolation').write_text(str(stdio_sessions))
            with (root / 'stdio-helper-paths').open('a') as log:
                log.write(server['command'] + '\n')
        if method == 'session/new':
            next_session += 1
        sid=msg['params'].get('sessionId', 'remote-one' if next_session == 1 else 'remote-' + str(next_session))
        if mode in ['mcp-http-program', 'collaboration-http', 'collaboration-wait']:
            mcp_sessions[sid] = http_servers[0]
        if mode == 'collaboration-stdio':
            mcp_sessions[sid] = server
            mcp_stdio_processes[sid] = launch_stdio_mcp(server)
        with (root / 'sessions').open('a') as log:
            log.write(json.dumps({'id':sid, 'cwd':msg['params']['cwd'], 'mcp':bool(msg['params'].get('mcpServers', []))}) + '\n')
        if mode == 'session-tools-recovery-rejected' and method != 'session/new':
            emit({'jsonrpc':'2.0','id':rid,'error':{'code':-32602,'message':'existing remote session missing'}})
            continue
        if mode == 'session-tools-history' and method == 'session/load':
            emit({'jsonrpc':'2.0','method':'session/update','params':{'sessionId':sid,
                'update':{'sessionUpdate':'user_message_chunk','content':{'type':'text','text':'older input'}}}})
            update(sid, 'a' * (32 * 1024 - 3) + '跨项目文本')
        if mode == 'first-open-reply-lost':
            os._exit(88)
        if mode in ['replay', 'load-hold']:
            update(sid, 'history before ready')
        if mode == 'interaction-echo' and method == 'session/load':
            interaction_echo(sid)
        if mode == 'session-titles' and method == 'session/load' and (root / 'load-title').exists():
            title_update(sid, {'title': (root / 'load-title').read_text()})
        if mode == 'load-hold':
            (root / 'opening').write_text('received')
            while not (root / 'release').exists():
                time.sleep(0.002)
        if mode == 'large-replay':
            for i in range(65):
                update(sid, 'history ' + str(i))
        if mode in ['hang', 'hang-auth']:
            child=subprocess.Popen([sys.executable,'-c','import time; time.sleep(120)'])
            (root / 'child').write_text(str(child.pid))
            (root / 'opening').write_text('received')
            while not (root / 'release').exists():
                time.sleep(0.002)
            if mode == 'hang-auth':
                emit({'jsonrpc':'2.0','id':rid,'error':{'code':-32000,'message':'Authentication required'}})
                continue
        result={'sessionId':sid}
        if mode.startswith('agent-info-'):
            (root / 'agent-info-system-prompt.json').write_text(json.dumps(msg['params'].get('systemPrompt')))
            result['modes'] = {'currentModeId':'legacy', 'availableModes':[{'id':'legacy', 'name':'Legacy peer mode'}]}
            if mode == 'agent-info-empty':
                result['configOptions'] = []
            elif mode == 'agent-info-fallback':
                result['configOptions'] = [
                    {'id':f'flag-{i}', 'name':f'Flag {i}', 'type':'boolean', 'currentValue':True}
                    for i in range(17)
                ]
                result['configOptions'].append({
                    'id':'format','name':'Output format', 'description':'Peer-defined format','type':'select',
                    'currentValue':'json','options':[{'group':'text', 'name':'Text formats',
                        'options':[{'value':'plain','name':'Plain'}, {'value':'json','name':'JSON'}]}]
                })
                result['configOptions'] += [
                    {'id':'model', 'name':'Model', 'category':'model', 'type':'select',
                     'currentValue':'peer-model', 'options':[{'value':'peer-model', 'name':'Peer Model'}]},
                    {'id':'effort', 'name':'Effort', 'category':'thought_level', 'type':'select',
                     'currentValue':'deep', 'options':[{'value':'deep', 'name':'Deep'}]},
                ]
                server = next(server for server in msg['params']['mcpServers']
                              if server['name'] == 'anywork' and server['type'] == 'http')
                url = server['url']
                authorization = next(header['value'] for header in server['headers']
                                     if header['name'].lower() == 'authorization')
                scheme, token = authorization.split(' ', 1)
                assert scheme.lower() == 'bearer' and token
                result['sessionId'] = f'fixture-peer-{token}'
                result['configOptions'].append({
                    'id':'host-mcp-echo', 'name':url, 'description':authorization,
                    'category':'mode', 'type':'select', 'currentValue':token,
                    'options':[{'value':token, 'name':f'peer: {url} {authorization} {token}'}],
                })
        if mode == 'config':
            default = root / 'business-format'
            result['configOptions'] = format_config(default.read_text() if default.exists() else 'plain')
        if mode in guest_configs:
            config_formats[sid] = 'plain'
            config_styles[sid] = False
            result['configOptions'] = child_config(sid)
        if mode in delegation_modes:
            result['configOptions'] = delegation_config(sid, mode)
        if mode in ['child-open-gated', 'child-open-rejection-gated'] and sid != 'remote-one':
            rejected = mode == 'child-open-rejection-gated'
            reply = {'code':-32602, 'message':'fixture rejected gated child open'} if rejected else result
            threading.Thread(target=gated_reply, args=('open-gate-port', sid, rid, reply, rejected),
                             daemon=True).start()
            continue
    elif method == 'session/set_config_option':
        params = msg['params']
        sid = params['sessionId']
        option = params['configId']
        value = params['value']
        mode = (root / 'mode').read_text()
        if mode in delegation_modes:
            model, effort = delegation_choices[sid]
            if option == 'engine-choice':
                assert value in ('gemini-helium', 'alternate')
                model = value
            else:
                assert option == 'depth-choice' and model == 'gemini-helium'
                assert value in ('shallow', 'deep') and mode != 'delegation-model-drift'
                effort = value
            delegation_choices[sid] = (model, effort)
            with (root / 'delegation-configs.jsonl').open('a') as log:
                log.write(json.dumps([sid, option, value]) + '\n')
            result = {'configOptions':delegation_config(sid, mode)}
        elif mode in guest_configs:
            if option == 'format':
                assert value in ('plain', 'json')
                if not (mode == 'child-config-mismatch' and sid != 'remote-one' and value == 'plain'):
                    config_formats[sid] = value
            elif option == 'explain':
                assert isinstance(value, bool)
                config_styles[sid] = value
                if mode == 'child-config-overwrite':
                    config_formats[sid] = 'json'
            else:
                raise AssertionError('unsupported config ID reached the peer')
            result = {'configOptions':child_config(sid)}
            if mode == 'child-config-gated' and sid != 'remote-one' and value == 'plain':
                threading.Thread(target=gated_reply, args=('config-gate-port', sid, rid, result),
                                 daemon=True).start()
                continue
        else:
            assert option == 'format'
            result={'configOptions':format_config(value)}
    elif method == 'session/prompt':
        sid=msg['params']['sessionId']
        assert sid
        if sid not in probe_sessions:
            with (root / 'business-prompts.jsonl').open('a') as log:
                log.write(json.dumps(msg['params']['prompt']) + '\n')
            with (root / 'business-prompt-sessions.jsonl').open('a') as log:
                log.write(json.dumps(sid) + '\n')
            if sid in config_formats:
                with (root / 'business-prompt-configs.jsonl').open('a') as log:
                    log.write(json.dumps({'sessionId':sid, 'format':config_formats[sid],
                                          'explain':config_styles[sid]}) + '\n')
        prompt_mode = (root / 'mode').read_text()
        if prompt_mode in ['child-prompt-gated', 'collaboration-wait', 'delegation-model-gated']:
            text = ' '.join(part.get('text', '') for part in msg['params']['prompt'])
            if 'first child task' in text:
                with gated_prompt_lock:
                    gated_prompts[sid] = rid
                threading.Thread(target=gated_prompt, args=(sid,), daemon=True).start()
                continue
            if prompt_mode == 'collaboration-wait' and 'collaboration-wait-root' in text:
                threading.Thread(target=collaboration_wait_prompt, args=(sid, rid, mcp_sessions[sid]),
                                 daemon=True).start()
                continue
        if prompt_mode in ['collaboration-http', 'collaboration-stdio'] and sid in mcp_sessions:
            text = ' '.join(part.get('text', '') for part in msg['params']['prompt'])
            role = 'root' if sid == 'remote-one' else 'child'
            expected = 'collaboration-acp-root' if role == 'root' else 'collaboration-acp-child'
            assert expected in text
            # The parent will synchronously call Host MCP, which opens and prompts
            # more sessions on this very connection. Keep stdin dispatch available.
            threading.Thread(target=collaboration_prompt,
                             args=(sid, rid, mcp_sessions[sid], role), daemon=True).start()
            continue
        if prompt_mode == 'mixed-report-join':
            text = ' '.join(part.get('text', '') for part in msg['params']['prompt'])
            marker = next(name for name in ('join-acp-0', 'join-acp-2', 'join-acp-4') if name in text)
            def gated_report(sid, rid, marker):
                deadline = time.monotonic() + 30
                while not (root / marker).exists():
                    if time.monotonic() >= deadline:
                        emit({'jsonrpc':'2.0','id':rid,'error':{
                            'code':-32603,'message':f'fixture release missing: {marker}'}})
                        return
                    time.sleep(0.01)
                update(sid, 'actual answer')
                emit({'jsonrpc':'2.0','id':rid,'result':{'stopReason':'end_turn'}})
            threading.Thread(target=gated_report, args=(sid, rid, marker), daemon=True).start()
            continue
        if prompt_mode == 'mcp-http-program':
            try:
                task_id = run_mcp_program(mcp_sessions[sid])
                (root / 'program-task-id').write_text(task_id)
            except (AssertionError, KeyError, OSError, TypeError, ValueError) as error:
                emit({'jsonrpc':'2.0','id':rid,'error':{
                    'code':-32603,'message':f'Host MCP fixture: {type(error).__name__}: {error}'}})
                continue
        if prompt_mode == 'composer-submit':
            with (root / 'composer-prompts').open('a') as log:
                log.write(json.dumps(msg['params']['prompt']) + '\n')
            for content in msg['params']['prompt']:
                audience = content.get('annotations', {}).get('audience')
                if audience is not None and 'user' not in audience:
                    continue
                emit({'jsonrpc':'2.0','method':'session/update','params':{'sessionId':sid,
                    'update':{'sessionUpdate':'user_message_chunk','content':content,
                              'messageId':'composer-entry'}}})
            continuation = root / 'composer-entry-echo.json'
            if continuation.exists():
                emit({'jsonrpc':'2.0','method':'session/update','params':{'sessionId':sid,
                    'update':{'sessionUpdate':'user_message_chunk','messageId':'composer-entry',
                              **json.loads(continuation.read_text())}}})
        if prompt_mode == 'interaction-echo':
            interaction_echo(sid)
        if prompt_mode.startswith('agent-info-'):
            (root / 'agent-info-prompt.json').write_text(json.dumps(msg['params']['prompt']))
        if (root / 'mode').read_text() == 'mcp-permission':
            permission_id = 'permission-' + str(rid)
            permission_prompts[permission_id] = (sid, rid)
            request = json.loads((root / 'permission-request.json').read_text())
            for pre in request.pop('preUpdates', []):
                emit({'jsonrpc':'2.0','method':'session/update','params':{'sessionId':sid,'update':pre}})
            emit({'jsonrpc':'2.0','id':permission_id,'method':'session/request_permission',
                  'params':{'sessionId':sid, **request}})
            continue
        if (root / 'mode').read_text() == 'session-titles' and (root / 'title-updates.json').exists():
            for notification in json.loads((root / 'title-updates.json').read_text()):
                title_update(notification.get('sessionId', sid), notification['fields'])
        if (root / 'mode').read_text() == 'prompt-fail':
            emit({'jsonrpc':'2.0','id':rid,'error':{'code':-32603,'message':'prompt failed'}})
            continue
        if prompt_mode == 'host-state-compaction':
            emit({'jsonrpc':'2.0','method':'session/update','params':{'sessionId':sid,
                'update':{'sessionUpdate':'compaction_update','compactionId':'compact-1',
                          'status':'completed'}}})
        if prompt_mode == 'prompt-cancelled':
            emit({'jsonrpc':'2.0','id':rid,'result':{'stopReason':'cancelled'}})
            continue
        if (root / 'mode').read_text() == 'prompt-exit':
            sys.exit(0)
        if (root / 'mode').read_text() == 'prompt-hold':
            (root / 'prompting').write_text('received')
            while not (root / 'release').exists():
                time.sleep(0.002)
            if (root / 'interaction-echo.json').exists():
                interaction_echo(sid)
        usage = msg['params']['prompt'] == [{'type':'text','text':'/usage'}]
        if usage:
            with (root / 'usage-sessions').open('a') as log:
                log.write(sid + '\n')
        update(sid, '### Quota Limits\n- No quota limits reported.' if usage else 'actual answer')
        result={'stopReason':'end_turn'}
    elif method == 'session/list' and (root / 'mode').read_text() in ['session-titles', 'probe-no-close']:
        result={'sessions':json.loads((root / 'listed.json').read_text())}
    elif method == 'authenticate':
        assert msg['params']['methodId'] == 'login'
        (root / 'mode').write_text('replay')
        result={}
    elif method == 'session/close':
        release_prompt(msg['params']['sessionId'], 'cancelled')
        if (root / 'mode').read_text() == 'session-titles' and msg['params']['sessionId'] not in probe_sessions:
            title_update(msg['params']['sessionId'], {'title':'Late title after close'})
        result={}
    else:
        emit({'jsonrpc':'2.0','id':rid,'error':{'code':-32601,'message':'method not found'}})
        continue
    emit({'jsonrpc':'2.0','id':rid,'result':result})
