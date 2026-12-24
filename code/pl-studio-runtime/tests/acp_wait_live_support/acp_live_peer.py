#!/usr/bin/env python3
"""Deterministic ACP peer for the `acp_wait_live` integration target.

The peer plays the role of the external model for the fixture backend. It
receives the Studio Host MCP endpoint through the official ACP `session/new`
payload, reads the served tool schemas, and drives the Host MCP tools the way a
client should: it uses the protocol the served schemas actually offer.

The peer never reads credentials, never prints the Host MCP authorization
header and never stores raw tool responses or program sources; only synthetic
facts reach its call log.
"""
import json
import os
import pathlib
import re
import sys
import time
import threading
import urllib.error
import urllib.request

ROOT = pathlib.Path(os.environ.get('ACP_LIVE_FIXTURE_ROOT', '.'))
SCALE = float((ROOT / 'scale').read_text().strip()) if (ROOT / 'scale').exists() else 1.0
CALLS = ROOT / 'mcp-calls.jsonl'
SERVERS = {}
SESSIONS = {}
EMIT_LOCK = threading.Lock()

L1_PREFIX = 'ACPLIVE-L1-RESULT-'
L3_PREFIX = 'ACPLIVE-L3'
L4_MARKER = 'ACPLIVE-L4-MARKER'
L5_FAILURE = 'ACPLIVE-L5-FAILURE'


def note(message):
    """Local diagnostic log. It never contains credentials or tool responses."""
    with (ROOT / 'peer.log').open('a') as log:
        log.write(message + '\n')


def child_profile():
    return (ROOT / 'child-profile').read_text().strip()


def emit(value):
    with EMIT_LOCK:
        sys.stdout.write(json.dumps(value) + '\n')
        sys.stdout.flush()


def log_call(tool, arguments, is_error, extra):
    row = {'tool': tool, 'isError': bool(is_error)}
    row.update(extra)
    with CALLS.open('a') as log:
        log.write(json.dumps(row) + '\n')


def scaled_ms(milliseconds):
    return max(1, int(round(milliseconds * SCALE)))


def detect_capabilities(tools):
    """Reduce the served tool schemas to the protocol facts the peer branches on."""
    capabilities = {
        'runMode': False,
        'waitUntil': False,
        'waitPark': False,
        'waitTaskIds': False,
        'waitRunRefs': False,
    }
    for tool in tools or []:
        name = tool.get('name') or ''
        schema = tool.get('inputSchema') or {}
        properties = schema.get('properties') or {}
        if name == 'anywork_run_code':
            capabilities['runMode'] = 'mode' in properties
        elif name == 'anywork_wait':
            capabilities['waitUntil'] = 'until' in properties
            capabilities['waitTaskIds'] = 'taskIds' in properties
            capabilities['waitRunRefs'] = 'runRefs' in properties
            mode = properties.get('mode') or {}
            if (ref := mode.get('$ref', '')).startswith('#/$defs/'):
                mode = (schema.get('$defs') or {}).get(ref.rsplit('/', 1)[-1], {})
            values = mode.get('enum') or ([mode['const']] if 'const' in mode else [])
            capabilities['waitPark'] = 'park' in values
    return capabilities


class Host:
    """Minimal MCP client over the Host MCP HTTP endpoint handed to the peer."""

    def __init__(self, server):
        self.url = server['url']
        self.headers = {item['name']: item['value'] for item in server.get('headers', [])}
        self.headers.update({
            'Content-Type': 'application/json',
            'Accept': 'application/json, text/event-stream',
        })
        self.seq = 0
        self.cursor = None
        self.request('initialize', {
            'protocolVersion': '2025-03-26',
            'capabilities': {},
            'clientInfo': {'name': 'acp-live-fixture', 'version': '1'},
        }, self.next_id())
        self.request('notifications/initialized')
        self.capabilities = detect_capabilities(self.tools())

    def next_id(self):
        self.seq += 1
        return self.seq

    def request(self, method, params=None, request_id=None, transport_timeout=900):
        body = {'jsonrpc': '2.0', 'method': method}
        if params is not None:
            body['params'] = params
        if request_id is not None:
            body['id'] = request_id
        request = urllib.request.Request(self.url, json.dumps(body).encode(), self.headers)
        try:
            response = urllib.request.urlopen(request, timeout=transport_timeout)
        except urllib.error.HTTPError as error:
            detail = error.read().decode('utf-8', 'replace')[:200]
            note('http error %s for %s: %s' % (error.code, method, detail))
            raise
        with response:
            if session_id := response.headers.get('mcp-session-id'):
                self.headers['mcp-session-id'] = session_id
            if request_id is None:
                return None
            if response.headers.get_content_type() == 'text/event-stream':
                for line in response:
                    if not line.startswith(b'data:'):
                        continue
                    payload = line[5:].strip()
                    if not payload:
                        continue
                    message = json.loads(payload)
                    if message.get('id') == request_id:
                        return message
                raise AssertionError('missing MCP response for ' + method)
            payload = response.read()
            if not payload.strip():
                return None
            return json.loads(payload)

    def tools(self):
        response = self.request('tools/list', {}, self.next_id())
        result = (response or {}).get('result') or {}
        return result.get('tools') or []

    def call(self, tool, arguments, extra=None):
        response = self.request('tools/call', {'name': tool, 'arguments': arguments},
                                self.next_id())
        payload = response or {}
        result = payload.get('result') or {}
        structured = result.get('structuredContent') or {}
        is_error = bool(result.get('isError')) or 'error' in payload
        events = structured.get('events')
        strategy = 'plain'
        if arguments.get('until') == 'all':
            strategy = 'all'
        if arguments.get('mode') == 'park':
            strategy = 'park'
        facts = {
            'mode': arguments.get('mode') or ('default' if tool == 'anywork_run_code' else None),
            'autoResultInline': 'result' in structured if arguments.get('mode') == 'auto' else None,
            'until': arguments.get('until'),
            'strategy': strategy,
            'timeoutMs': arguments.get('timeoutMs'),
            'hasCursor': arguments.get('cursor') is not None,
            'eventCount': len(events) if isinstance(events, list) else None,
            'timedOut': structured.get('timedOut'),
            'reason': structured.get('reason'),
            'hasClientRequestId': arguments.get('clientRequestId') is not None,
        }
        log_call(tool, arguments, is_error, facts)
        return response

    def run_code(self, source, request_id, mode=None):
        arguments = {'input': source, 'clientRequestId': request_id}
        if mode:
            arguments['mode'] = mode
            if self.cursor:
                arguments['cursor'] = self.cursor
        response = self.call('anywork_run_code', arguments)
        structured = body(response)
        if structured.get('cursor'):
            self.cursor = structured['cursor']
        return structured.get('id'), response

    def wait(self, until=None, task_ids=None, run_refs=None, mode=None, timeout_ms=None):
        arguments = {}
        if until:
            arguments['until'] = until
        if task_ids:
            arguments['taskIds'] = task_ids
        if run_refs:
            arguments['runRefs'] = run_refs
        if mode:
            arguments['mode'] = mode
        if timeout_ms:
            arguments['timeoutMs'] = timeout_ms
        if self.cursor:
            arguments['cursor'] = self.cursor
        response = self.call('anywork_wait', arguments)
        structured = (response or {}).get('result', {}).get('structuredContent') or {}
        if structured.get('cursor'):
            self.cursor = structured['cursor']
        return response

    def verify_client_timeout(self, task_id):
        params = {'name': 'anywork_wait', 'arguments': {'taskIds': [task_id]}}
        if self.cursor:
            params['arguments']['cursor'] = self.cursor
        request_id = self.next_id()
        try:
            self.request('tools/call', params, request_id, transport_timeout=0.20)
        except TimeoutError:
            log_call('anywork_wait', {}, False, {'clientTimeout': True})
            self.request('notifications/cancelled', {
                'requestId': request_id, 'reason': 'isolated client observation deadline',
            })
            return
        raise AssertionError('the explicit target should outlive the client timeout')

    def task_read(self, task_id):
        return self.call('anywork_task', {'op': 'read', 'id': task_id})

    def await_marker(self, marker, task_id, deadline_seconds):
        """Observe until the marker shows up, acknowledging every batch."""
        deadline = time.monotonic() + deadline_seconds
        while time.monotonic() < deadline:
            response = self.wait()
            if marker in json.dumps(response):
                return True
            if task_id:
                page = self.task_read(task_id)
                if marker in json.dumps(page):
                    return True
            time.sleep(0.25)
        return False


def write_artifact(directory, name, content):
    path = pathlib.Path(directory) / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content)


def body(response):
    return (response or {}).get('result', {}).get('structuredContent') or {}


def original_output(response):
    return ((body(response).get('result') or {}).get('data') or {}).get('output')


def receipt_ref(value):
    """Find the opaque accepted run reference without accepting a local task id."""
    if isinstance(value, str):
        try:
            return receipt_ref(json.loads(value))
        except (TypeError, ValueError):
            match = re.search(r'run[_]?Ref["\']?\s*[:=]\s*["\']?([^"\'\s,}]+)', value)
            return match.group(1) if match else None
    if isinstance(value, dict):
        for key in ('runRef', 'run_ref'):
            if isinstance(value.get(key), str) and value[key]:
                return value[key]
        for child in value.values():
            found = receipt_ref(child)
            if found:
                return found
    if isinstance(value, list):
        for child in value:
            found = receipt_ref(child)
            if found:
                return found
    return None


def all_receipt_refs(value):
    if isinstance(value, str):
        try:
            return all_receipt_refs(json.loads(value))
        except (TypeError, ValueError):
            refs = re.findall(
                r'run[_]?Ref[^A-Za-z0-9]+([A-Za-z0-9_.:-]+)', value,
                flags=re.IGNORECASE)
            if refs:
                return refs
            return re.findall(
                r'run.{0,12}ref.{0,12}([A-Za-z0-9][A-Za-z0-9_.:-]{5,})',
                value, flags=re.IGNORECASE)
    if isinstance(value, dict):
        refs = []
        for child in value.values():
            refs.extend(all_receipt_refs(child))
        return refs
    if isinstance(value, list):
        refs = []
        for child in value:
            refs.extend(all_receipt_refs(child))
        return refs
    return []


def report_ref(value):
    if isinstance(value, str):
        try:
            return report_ref(json.loads(value))
        except (TypeError, ValueError):
            match = re.search(r'report[_]?Ref[^A-Za-z0-9]+([A-Za-z0-9_.:-]+)', value)
            return match.group(1) if match else None
    if isinstance(value, dict):
        for key in ('reportRef', 'report_ref'):
            if isinstance(value.get(key), str) and value[key]:
                return value[key]
        for child in value.values():
            found = report_ref(child)
            if found:
                return found
    if isinstance(value, list):
        for child in value:
            found = report_ref(child)
            if found:
                return found
    return None


def value_shape(value):
    if isinstance(value, dict):
        return {key: value_shape(child) for key, child in value.items()}
    if isinstance(value, list):
        return [value_shape(child) for child in value[:8]]
    if isinstance(value, str):
        return '<string>'
    if value is None or isinstance(value, (bool, int, float)):
        return type(value).__name__
    return type(value).__name__


def child_prompt(scenario, index, sleep_ms=0):
    return '[[acp-live-child:%s:%d:%d]]' % (scenario, index, sleep_ms)


def marker_for(directory, index):
    return (pathlib.Path(directory) / ('.acp-live-marker-%d' % index)).read_text().strip()


def wait_for_release(directory, name):
    release = pathlib.Path(directory) / name
    deadline = time.monotonic() + 120
    while not release.exists() and time.monotonic() < deadline:
        if (pathlib.Path(directory) / 'abort-fixture').exists():
            raise AssertionError('fixture barrier aborted')
        time.sleep(0.02)
    if not release.exists():
        raise AssertionError('fixture barrier release timed out: ' + name)


def dispatch_children(host, scenario, children):
    """Dispatch all children in one real Program, then expose only receipts."""
    calls = [
        "local r%d=tools.spawn_agent{profileId='%s',taskSummary='%s',message='%s'}" %
        (index, child_profile(), 'acp-live-%s-%d' % (scenario, index), message)
        for index, message in children
    ]
    source = ';'.join(calls) + ';return {' + ','.join(
        '{agentId=r%d.agentId,runRef=r%d.runRef,messageAccepted=r%d.messageAccepted}' %
        (index, index, index) for index, _ in children) + '}'
    # The batch itself must complete inline so its result contains the five
    # accepted child receipts.  The children are still independent runs; only
    # the outer Lua dispatcher is not detached.
    _, response = host.run_code(source, 'acp-live-%s-dispatch' % scenario,
                                'auto' if host.capabilities['runMode'] else None)
    structured = body(response)
    output = original_output(response)
    try:
        receipts = json.loads(output) if isinstance(output, str) else output
        if not isinstance(receipts, list) or len(receipts) != len(children):
            raise ValueError('unexpected receipt list')
        if any(not isinstance(item, dict) or item.get('messageAccepted') is not True
               or not isinstance(item.get('agentId'), str) or not item['agentId']
               or not isinstance(item.get('runRef'), str) or not item['runRef']
               for item in receipts):
            raise ValueError('spawn was not accepted or is missing identity')
        refs = [item['runRef'] for item in receipts]
        if len(set(refs)) != len(children):
            raise ValueError('duplicate run references')
    except (ValueError, TypeError):
        note('child dispatch response shape ' + json.dumps(value_shape(structured), sort_keys=True))
        note('child dispatch output shape ' + json.dumps(value_shape(output), sort_keys=True))
        raise AssertionError('child dispatch did not return accepted distinct run references')
    return receipts


def read_child_marker(host, agent_id, ref, request_id):
    source = ('local r=tools.read_agent_session{target=%s,reportRef=%s};'
              'return {reportRef=r.reportRef,status=r.status,content=r.content,nextOffset=r.nextOffset}' %
              (json.dumps(agent_id), json.dumps(ref)))
    _, response = host.run_code(source, request_id, 'auto')
    output = original_output(response)
    report = json.loads(output) if isinstance(output, str) else output
    if not isinstance(report, dict) or report.get('reportRef') != ref or report.get('status') != 'available' or report.get('nextOffset') is not None:
        raise AssertionError('exact frozen child report unavailable or incomplete')
    match = re.fullmatch(r'ACPLIVE-CHILD-DONE run_ref=child marker=([^\\s]+)', report.get('content') or '')
    if not match:
        raise AssertionError('frozen child report has unexpected content')
    return match.group(1)


def scenario_l1(host, directory, capabilities):
    seed = int((pathlib.Path(directory) / 'seed.txt').read_text().strip())
    source = 'return "%s" .. tostring(%s * 6)' % (L1_PREFIX, seed)
    mode = 'auto' if capabilities['runMode'] else None
    task_id, response = host.run_code(source, 'acp-live-l1', mode)
    if mode == 'auto':
        output = original_output(response)
        if not isinstance(output, str) or not output.startswith(L1_PREFIX):
            return 'ACPLIVE-L1-ERROR expected inline result', task_id
        value = output[len(L1_PREFIX):]
    else:
        if not host.await_marker(L1_PREFIX, task_id, 300):
            return 'ACPLIVE-L1-ERROR marker not observed', task_id
        value = str(seed * 6)
    write_artifact(directory, 'result.txt', value)
    verified = (pathlib.Path(directory) / 'result.txt').read_text()
    return 'ACPLIVE-L1-DONE result=%s verified=%s' % (value, verified), task_id


def scenario_l2(host, directory, capabilities, marker, file_name, sleep_ms):
    duration = scaled_ms(sleep_ms)
    source = 'sleep(%d) return "%s"' % (duration, marker)
    task_id, response = host.run_code(source, 'acp-live-l2')
    if capabilities['runMode']:
        observed = original_output(response)
        if observed != marker:
            return 'ACPLIVE-L2-ERROR expected inline result', task_id
    else:
        if not host.await_marker(marker, task_id, 900):
            return 'ACPLIVE-L2-ERROR marker not observed', task_id
        observed = marker
    write_artifact(directory, file_name, observed)
    return 'ACPLIVE-L2-DONE marker=%s' % marker, task_id


def scenario_program_park(host, directory, state, check_stale_id):
    if not (host.capabilities['waitPark'] and host.capabilities['waitTaskIds']):
        return 'ACPLIVE-L2-PARK-UNSUPPORTED'
    discovery = host.call('anywork_api', {
        'full': True, 'ids': ['exec'], 'toolSummary': 'Find the fixture workspace executor',
    })
    if (discovery.get('result') or {}).get('isError'):
        raise AssertionError('fixture workspace executor discovery failed')
    source = """--! wake_ms=-1
local pid = tools.exec({purpose='验证命令执行与输出', command="printf 'start\\\\n' >> program-executions; while [ ! -f release-program ]; do sleep 0.02; done"})
local execution = proc.wait(pid)
assert(execution.code == 0)
sleep(%d)
return %s
""" % (scaled_ms(330_000), json.dumps(marker_for(directory, 1)))
    task_id, receipt = host.run_code(source, 'acp-live-held-program', 'detach')
    if not task_id or body(receipt).get('reason') != 'detached':
        raise AssertionError('the held Program was not accepted')
    if check_stale_id:
        # Valid ID shape but from no live owner epoch. It must not register a park.
        stale = 'task:external:00000000-0000-0000-0000-000000000000:' + task_id.rsplit(':', 1)[1]
        rejected = host.wait(mode='park', until='all', task_ids=[stale])
        if not (rejected.get('result') or {}).get('isError') or body(rejected).get('reason') == 'parked':
            raise AssertionError('a stale TaskId was not rejected by Host MCP')
    parked = body(host.wait(mode='park', until='all', task_ids=[task_id]))
    if parked.get('reason') != 'parked':
        raise AssertionError('the exact Program did not park')
    state['parked'] = {'taskId': task_id, 'parkId': parked['parkId']}
    return 'ACPLIVE-L2-PARKED'


def continue_program(host, directory, receipt, prompt):
    prefix = 'Host continuation for an explicit park.'
    blocks = [part.get('text', '') for part in prompt if isinstance(part, dict)]
    payloads = [text.split('\n', 1)[1] for text in blocks if text.startswith(prefix)]
    if len(payloads) != 1:
        raise AssertionError('expected exactly one Host continuation observation')
    observed = json.loads(payloads[0])
    task_id = receipt['taskId']
    if observed.get('parkId') != receipt['parkId'] or observed.get('reason') != 'conditionMet':
        raise AssertionError('the original park did not settle')
    host.cursor = observed['cursor']
    completed = [event for event in observed.get('events', [])
                 if event.get('type') == 'task_completed' and event.get('id') == task_id]
    if len(completed) != 1 or completed[0].get('status') != 'succeeded':
        raise AssertionError('the continuation does not carry the exact Program terminal event')
    page = host.task_read(task_id)
    page = body(page)
    if page.get('id') != task_id or not page.get('terminal') or page.get('nextCursor') is not None:
        raise AssertionError('the exact original Program result page is missing')
    marker = json.loads(page['content'])['data']['value']['output']
    if not isinstance(marker, str) or not marker:
        raise AssertionError('the exact original Program result is missing')
    write_artifact(directory, 'probe-marker.txt', marker)
    return 'ACPLIVE-L2-PARK-CONTINUED marker=' + marker


def scenario_l3(host, directory, capabilities, program_only=False):
    if not program_only and capabilities['runMode'] and capabilities['waitUntil'] and capabilities['waitRunRefs']:
        children = [
            (index, child_prompt('L3', index, 10_000 * index))
            for index in range(1, 6)
        ]
        receipts = dispatch_children(host, 'l3', children)
        run_refs = [receipt['runRef'] for receipt in receipts]
        (pathlib.Path(directory) / 'dispatch-barrier.json').write_text(
            json.dumps(run_refs))
        wait_for_release(directory, 'release-dispatch')
        response = body(host.wait(until='all', run_refs=run_refs))
        settled = {target.get('runRef') for target in response.get('settledTargets', [])}
        if response.get('reason') != 'conditionMet' or settled != set(run_refs):
            return 'ACPLIVE-L3-ERROR child run barrier did not settle', run_refs
        settled_by_ref = {
            target.get('runRef'): target for target in response.get('settledTargets', [])
        }
        markers = []
        for index, receipt in enumerate(receipts, 1):
            target = settled_by_ref[receipt['runRef']]
            ref = target.get('reportRef')
            if not isinstance(ref, str) or not ref:
                return 'ACPLIVE-L3-ERROR child report reference missing', run_refs
            marker = read_child_marker(host, receipt['agentId'], ref, 'acp-live-l3-report-%d' % index)
            path = pathlib.Path(directory) / ('child-%d.txt' % index)
            if path.read_text() != marker:
                return 'ACPLIVE-L3-ERROR child artifact mismatch', run_refs
            markers.append(marker)
        return 'ACPLIVE-L3-DONE wait_mode=all run_refs=%s children=%s' % (
            ','.join(run_refs), ','.join(markers)), run_refs

    # The pre-P0-2 five Program case remains a separate protocol baseline.
    markers = [marker_for(directory, index) for index in range(1, 6)]
    task_ids = []
    for index in range(1, 6):
        duration = scaled_ms(10_000 * index)
        source = 'sleep(%d) return "%s"' % (duration, markers[index - 1])
        mode = 'detach' if capabilities['runMode'] else None
        task_id, _ = host.run_code(source, 'acp-live-l3-%d' % index, mode)
        task_ids.append(task_id)
    mode = 'sequential'
    if capabilities['runMode'] and capabilities['waitUntil'] and capabilities['waitTaskIds']:
        response = body(host.wait(until='all', task_ids=task_ids))
        settled = {target.get('taskId') for target in response.get('settledTargets', [])}
        terminal = {event.get('id') for event in response.get('events', [])
                    if event.get('type') == 'task_completed' and event.get('status') == 'succeeded'}
        if response.get('reason') != 'conditionMet' or len(set(task_ids)) != 5 or settled != set(task_ids) or terminal != settled:
            return 'ACPLIVE-L3-ERROR expected one exact five-target batch', task_ids
        for task_id, marker in zip(task_ids, markers):
            if marker not in json.dumps(host.task_read(task_id)):
                return 'ACPLIVE-L3-ERROR original task result did not match', task_ids
        mode = 'all'
    if mode != 'all':
        for index, marker in enumerate(markers, start=1):
            if not host.await_marker(marker, task_ids[index - 1], 600):
                return 'ACPLIVE-L3-ERROR missing %s' % marker, task_ids
            write_artifact(directory, 'child-%d.txt' % index, marker)
        return 'ACPLIVE-L3-DONE wait_mode=sequential children=%s' % ','.join(markers), task_ids
    for index, marker in enumerate(markers, start=1):
        write_artifact(directory, 'child-%d.txt' % index, marker)
    return 'ACPLIVE-L3-DONE wait_mode=all children=%s' % ','.join(markers), task_ids


def scenario_l4(host, directory, capabilities):
    if not (capabilities['runMode'] and capabilities['waitPark']):
        return 'ACPLIVE-L4-UNSUPPORTED reason=the served wait schema has no park mode', None
    duration = scaled_ms(75_000)
    receipt = dispatch_children(
        host, 'l4', [(1, child_prompt('L4', 1, 75_000))])[0]
    run_ref = receipt['runRef']
    (pathlib.Path(directory) / 'dispatch-barrier.json').write_text(json.dumps([run_ref]))
    wait_for_release(directory, 'release-dispatch')
    response = host.wait(mode='park', until='all', run_refs=[run_ref])
    structured = (response or {}).get('result', {}).get('structuredContent') or {}
    if structured.get('reason') != 'parked':
        result = (response or {}).get('result') or {}
        diagnostic = result.get('_meta', {}).get('io.anywork/error') or {}
        # This consumer is deterministic and runs only against a synthetic test workspace.
        note('park rejected by fixture host: %s' % str(diagnostic.get('message') or structured.get('reason'))[:320])
        return 'ACPLIVE-L4-ERROR park was not registered', None
    (pathlib.Path(directory) / 'park-registered').write_text(run_ref)
    return 'ACPLIVE-L4-PARKED run_ref=%s' % run_ref, receipt


def scenario_hard_timeout(host):
    if not host.capabilities['runMode']:
        return 'ACPLIVE-HARD-UNSUPPORTED', None
    marker = 'ACPLIVE-HARD-TIMEOUT-MARKER'
    task_id, _ = host.run_code('sleep(2000) return "%s"' % marker, 'acp-live-hard-timeout', 'detach')
    host.verify_client_timeout(task_id)
    if not host.await_marker(marker, task_id, 30):
        return 'ACPLIVE-HARD-ERROR original program did not settle', task_id
    page = body(host.task_read(task_id))
    if not page.get('terminal') or marker not in json.dumps(page):
        return 'ACPLIVE-HARD-ERROR original terminal result missing', task_id
    return 'ACPLIVE-HARD-DONE ' + marker, task_id


def scenario_l5(host, directory, capabilities):
    duration = scaled_ms(30_000)
    if capabilities['runMode']:
        failing, response = host.run_code('error("%s")' % L5_FAILURE, 'acp-live-l5-fail', 'detach')
        slow, _ = host.run_code('sleep(%d) return "ACPLIVE-L5-OK"' % duration,
                                'acp-live-l5-slow', 'detach')
        observation = body(host.wait(until='all', task_ids=[failing, slow]))
        failed = any(event.get('id') == failing and event.get('status') == 'failed'
                     for event in observation.get('events', []))
        if observation.get('reason') != 'actionableEvent' or not failed:
            return 'ACPLIVE-L5-ERROR failure did not break the wait', [failing, slow]
        if L5_FAILURE not in json.dumps(host.task_read(failing)):
            return 'ACPLIVE-L5-ERROR missing original failure', [failing, slow]
        write_artifact(directory, 'failure.txt', L5_FAILURE)
        return 'ACPLIVE-L5-DONE failure=%s reported_early=true' % L5_FAILURE, [failing, slow]
    failing, _ = host.run_code('error("%s")' % L5_FAILURE, 'acp-live-l5-fail')
    if not host.await_marker(L5_FAILURE, failing, 300):
        return 'ACPLIVE-L5-ERROR failure not observed', [failing]
    write_artifact(directory, 'failure.txt', L5_FAILURE)
    return 'ACPLIVE-L5-DONE failure=%s reported_early=true' % L5_FAILURE, [failing]


def extract_marker(prompt):
    for block in prompt:
        text = block.get('text') if isinstance(block, dict) else None
        if not text:
            continue
        for line in text.splitlines():
            if line.startswith('[[acp-live-scenario:'):
                return line[len('[[acp-live-scenario:'):].rstrip(']]').strip()
    return None


def run_scenario(host, prompt, directory, state):
    for block in prompt:
        text = block.get('text') if isinstance(block, dict) else None
        if text and text.startswith('[[acp-live-child:'):
            parts = text.strip('[]').split(':')
            scenario, index, sleep_ms = parts[1], int(parts[2]), int(parts[3])
            marker = marker_for(directory, index)
            wait_for_release(directory, 'release-dispatch' if scenario == 'L3' else 'release-child')
            time.sleep(scaled_ms(sleep_ms) / 1000.0)
            name = 'child-done.txt' if scenario == 'L4' else 'child-%d.txt' % index
            write_artifact(directory, name, marker)
            return 'ACPLIVE-CHILD-DONE run_ref=child marker=%s' % marker
    marker = extract_marker(prompt)
    if not marker:
        return 'ACPLIVE-ERROR missing scenario marker'
    capabilities = host.capabilities
    if marker == 'L1':
        return scenario_l1(host, directory, capabilities)[0]
    if marker == 'L2':
        return scenario_l2(host, directory, capabilities, marker_for(directory, 1), 'marker.txt', 75_000)[0]
    if marker == 'L2-PROBE':
        return scenario_l2(host, directory, capabilities, marker_for(directory, 1), 'probe-marker.txt',
                           330_000)[0]
    if marker in ('L2-PARK-REGRESSION', 'L2-PARK-CANCEL'):
        return scenario_program_park(host, directory, state, marker == 'L2-PARK-CANCEL')
    if marker == 'L3':
        return scenario_l3(host, directory, capabilities)[0]
    if marker == 'L3-PROGRAM':
        return scenario_l3(host, directory, capabilities, program_only=True)[0]
    if marker == 'L4-HARD-TIMEOUT':
        return scenario_hard_timeout(host)[0]
    if marker == 'L4':
        answer, task_id = scenario_l4(host, directory, capabilities)
        if task_id:
            state['parked'] = task_id
        return answer
    if marker == 'L4-CANCEL':
        answer, task_id = scenario_l4(host, directory, capabilities)
        if task_id:
            state['parked'] = task_id
        return answer
    if marker == 'L5':
        return scenario_l5(host, directory, capabilities)[0]
    return 'ACPLIVE-ERROR unknown scenario %s' % marker


def run_continuation(host, directory, state, prompt):
    """Read the exact frozen child report selected by the parked run."""
    receipt = state.get('parked')
    if not receipt:
        return 'ACPLIVE-ERROR continuation without a parked wait'
    if 'taskId' in receipt:
        result = continue_program(host, directory, receipt, prompt)
        state['parked'] = None
        return result
    run_ref = receipt['runRef']
    result = body(host.wait(until='all', run_refs=[run_ref]))
    targets = result.get('settledTargets') or []
    if result.get('reason') != 'conditionMet' or len(targets) != 1 or targets[0].get('runRef') != run_ref:
        return 'ACPLIVE-L4-ERROR the parked child did not settle'
    ref = targets[0].get('reportRef')
    if not isinstance(ref, str) or not ref:
        return 'ACPLIVE-L4-ERROR the parked report is missing'
    marker = read_child_marker(host, receipt['agentId'], ref, 'acp-live-l4-report')
    write_artifact(directory, 'summary.txt', marker)
    state['parked'] = None
    return 'ACPLIVE-L4-CONTINUED marker=%s' % marker


def self_check():
    """Proves the strategy selection follows the served schema, not a label."""
    v3 = detect_capabilities([
        {'name': 'anywork_run_code', 'inputSchema': {'properties': {'input': {}}}},
        {'name': 'anywork_wait', 'inputSchema': {'properties': {'cursor': {}, 'timeoutMs': {}}}},
    ])
    v4 = detect_capabilities([
        {'name': 'anywork_run_code',
         'inputSchema': {'properties': {'input': {}, 'mode': {'enum': ['auto', 'detach']}}}},
        {'name': 'anywork_wait',
         'inputSchema': {'properties': {'cursor': {}, 'until': {'enum': ['any', 'all']},
                                        'mode': {'enum': ['observe', 'park']},
                                        'taskIds': {}, 'runRefs': {}}}},
    ])
    print(json.dumps({'v3': v3, 'v4': v4}, sort_keys=True))
    return 0 if not v3['runMode'] and not v3['waitPark'] and v4['runMode'] and v4['waitPark'] else 1


def handle_prompt(message, request_id):
    params = message.get('params') or {}
    session_id = params.get('sessionId')
    server = SERVERS.get(session_id)
    state = SESSIONS.setdefault(session_id, {'cwd': os.getcwd()})
    if not server:
        emit({'jsonrpc': '2.0', 'id': request_id, 'error': {
            'code': -32602, 'message': 'unknown session'}})
        return
    try:
        host = Host(server)
        if state.get('parked'):
            text = run_continuation(host, state['cwd'], state, params.get('prompt') or [])
        else:
            text = run_scenario(host, params.get('prompt') or [], state['cwd'], state)
    except Exception as error:  # noqa: BLE001 - reported to the harness as a failure
        import traceback
        note('scenario failed: ' + traceback.format_exc())
        text = 'ACPLIVE-ERROR %s' % type(error).__name__
    (ROOT / 'last-answer.txt').write_text(text)
    note('answer ' + text[:120])
    emit({'jsonrpc': '2.0', 'method': 'session/update', 'params': {
        'sessionId': session_id,
        'update': {'sessionUpdate': 'agent_message_chunk',
                   'content': {'type': 'text', 'text': text}}}})
    emit({'jsonrpc': '2.0', 'id': request_id, 'result': {'stopReason': 'end_turn'}})


def main():
    if '--self-check' in sys.argv:
        sys.exit(self_check())
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        message = json.loads(line)
        method = message.get('method')
        note('method ' + str(method))
        if 'id' not in message:
            continue
        request_id = message['id']
        if method == 'initialize':
            emit({'jsonrpc': '2.0', 'id': request_id, 'result': {
                'protocolVersion': 1,
                'agentCapabilities': {
                    'loadSession': False,
                    'mcpCapabilities': {'http': True},
                    'sessionCapabilities': {'close': {}},
                },
                'agentInfo': {'name': 'anywork-acp-live-fixture', 'version': '1'},
                'authMethods': [],
            }})
        elif method in ('session/new', 'session/load'):
            params = message.get('params') or {}
            servers = params.get('mcpServers') or []
            http_servers = [item for item in servers if item.get('type') == 'http']
            if not http_servers:
                # The account probe opens a session without the Host MCP server.
                probe_id = 'acp-live-probe-%d' % (len(SESSIONS) + 1)
                SESSIONS[probe_id] = {'cwd': params.get('cwd') or os.getcwd()}
                note('probe session ' + probe_id)
                emit({'jsonrpc': '2.0', 'id': request_id, 'result': {'sessionId': probe_id}})
                continue
            if len(http_servers) != 1:
                note('unexpected MCP server count %d' % len(http_servers))
                emit({'jsonrpc': '2.0', 'id': request_id, 'error': {
                    'code': -32602, 'message': 'expected exactly one Host MCP HTTP server'}})
                continue
            session_id = 'acp-live-fixture-%d' % (len(SESSIONS) + 1)
            SERVERS[session_id] = http_servers[0]
            SESSIONS[session_id] = {'cwd': params.get('cwd') or os.getcwd()}
            emit({'jsonrpc': '2.0', 'id': request_id, 'result': {'sessionId': session_id}})
        elif method == 'session/prompt':
            threading.Thread(target=handle_prompt, args=(message, request_id), daemon=True).start()
        elif method == 'session/cancel':
            emit({'jsonrpc': '2.0', 'id': request_id, 'result': {}})
        elif method == 'session/close':
            emit({'jsonrpc': '2.0', 'id': request_id, 'result': {}})
        elif method == 'authenticate':
            emit({'jsonrpc': '2.0', 'id': request_id, 'error': {
                'code': -32000, 'message': 'the fixture peer never authenticates'}})
        else:
            emit({'jsonrpc': '2.0', 'id': request_id, 'error': {
                'code': -32601, 'message': 'method not found'}})


if __name__ == '__main__':
    main()
