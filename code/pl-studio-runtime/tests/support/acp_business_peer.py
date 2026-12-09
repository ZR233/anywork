
import json, os, pathlib, subprocess, sys, threading, time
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
mcp_http_sessions = {}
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

def run_mcp_program(server):
    headers = {entry['name']: entry['value'] for entry in server['headers']}
    headers.update({'Content-Type': 'application/json', 'Accept': 'application/json, text/event-stream'})

    def request(method, params=None, request_id=None):
        body = {'jsonrpc': '2.0', 'method': method}
        if params is not None:
            body['params'] = params
        if request_id is not None:
            body['id'] = request_id
        req = urllib.request.Request(server['url'], json.dumps(body).encode(), headers)
        with urllib.request.urlopen(req, timeout=5) as response:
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

    request('initialize', {'protocolVersion': '2025-03-26', 'capabilities': {},
                           'clientInfo': {'name': 'acp-program-fixture', 'version': '1'}}, 1)
    request('notifications/initialized')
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
        capabilities={'loadSession':True, 'mcpCapabilities':{'http': mode != 'mcp-stdio'}, 'sessionCapabilities':{'close':{}}}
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
            emit({'jsonrpc':'2.0','id':rid,'result':result})
            continue
        if mode in ['mcp-http', 'mcp-http-program']:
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
        if mode == 'mcp-stdio':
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
        if mode == 'mcp-http-program':
            mcp_http_sessions[sid] = http_servers[0]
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
    elif method == 'session/set_config_option':
        assert msg['params']['configId'] == 'format'
        result={'configOptions':format_config(msg['params']['value'])}
    elif method == 'session/prompt':
        sid=msg['params']['sessionId']
        assert sid
        if sid not in probe_sessions:
            with (root / 'business-prompts.jsonl').open('a') as log:
                log.write(json.dumps(msg['params']['prompt']) + '\n')
        prompt_mode = (root / 'mode').read_text()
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
                task_id = run_mcp_program(mcp_http_sessions[sid])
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
        if (root / 'mode').read_text() == 'session-titles' and msg['params']['sessionId'] not in probe_sessions:
            title_update(msg['params']['sessionId'], {'title':'Late title after close'})
        result={}
    else:
        emit({'jsonrpc':'2.0','id':rid,'error':{'code':-32601,'message':'method not found'}})
        continue
    emit({'jsonrpc':'2.0','id':rid,'result':result})
