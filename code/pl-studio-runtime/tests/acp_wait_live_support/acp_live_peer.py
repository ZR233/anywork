#!/usr/bin/env python3
"""Deterministic ACP peer for the `acp_wait_live` integration target.

The peer plays the role of the external model for the fixture backend. It
receives the Studio Host MCP endpoint through the official ACP `session/new`
payload, drives the Host MCP tools the way a real client would, and records
every tool call for the harness metrics.

The peer never reads credentials, never prints the Host MCP authorization
header and never stores raw tool responses; only synthetic arguments and
counters leave this process.
"""
import json
import os
import pathlib
import sys
import time
import urllib.request

ROOT = pathlib.Path(os.environ['ACP_LIVE_FIXTURE_ROOT'])
SCALE = float((ROOT / 'scale').read_text().strip()) if (ROOT / 'scale').exists() else 1.0
CALLS = ROOT / 'mcp-calls.jsonl'
SERVERS = {}
SESSIONS = {}


def note(message):
    """Local diagnostic log. It never contains credentials or tool responses."""
    with (ROOT / 'peer.log').open('a') as log:
        log.write(message + '\n')


def emit(value):
    sys.stdout.write(json.dumps(value) + '\n')
    sys.stdout.flush()


def log_call(tool, arguments, is_error, extra):
    row = {'tool': tool, 'arguments': arguments, 'isError': bool(is_error)}
    row.update(extra)
    with CALLS.open('a') as log:
        log.write(json.dumps(row) + '\n')


def scaled_ms(milliseconds):
    return max(1, int(round(milliseconds * SCALE)))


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
        self.seq += 1
        self.request('initialize', {
            'protocolVersion': '2025-03-26',
            'capabilities': {},
            'clientInfo': {'name': 'acp-live-fixture', 'version': '1'},
        }, self.seq)
        self.request('notifications/initialized')

    def request(self, method, params=None, request_id=None):
        body = {'jsonrpc': '2.0', 'method': method}
        if params is not None:
            body['params'] = params
        if request_id is not None:
            body['id'] = request_id
        request = urllib.request.Request(self.url, json.dumps(body).encode(), self.headers)
        try:
            response = urllib.request.urlopen(request, timeout=900)
        except urllib.error.HTTPError as error:
            detail = error.read().decode('utf-8', 'replace')[:400]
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

    def call(self, tool, arguments):
        self.seq += 1
        response = self.request('tools/call', {'name': tool, 'arguments': arguments}, self.seq)
        payload = response or {}
        result = payload.get('result') or {}
        is_error = bool(result.get('isError')) or 'error' in payload
        structured = result.get('structuredContent') or {}
        events = structured.get('events')
        log_call(tool, arguments, is_error, {
            'hasStructuredContent': result.get('structuredContent') is not None,
            'hasContent': bool(result.get('content')),
            'events': len(events) if isinstance(events, list) else None,
            'reason': structured.get('reason'),
            'timedOut': structured.get('timed_out'),
        })
        return response


def run_code(host, source, request_id):
    response = host.call('anywork_run_code', {'input': source, 'clientRequestId': request_id})
    payload = response or {}
    result = payload.get('result') or {}
    structured = result.get('structuredContent') or {}
    return structured.get('id')


def wait_for(host, marker, task_id, deadline_seconds):
    """Wait for a marker the way a client would: wait first, then read the task page."""
    deadline = time.monotonic() + deadline_seconds
    waits = 0
    empty_waits = 0
    while time.monotonic() < deadline:
        response = host.call('anywork_wait', {})
        waits += 1
        if marker in json.dumps(response):
            return True, waits, empty_waits
        empty_waits += 1
        if task_id:
            page = host.call('anywork_task', {'op': 'read', 'id': task_id})
            if marker in json.dumps(page):
                return True, waits, empty_waits
        # A client that still has nothing waits instead of spinning on the task page.
        time.sleep(0.25)
    return False, waits, empty_waits


def park_attempt(host, task_ids):
    """Try the explicit park wait; an unsupported backend must be reported as such."""
    response = host.call('anywork_wait', {
        'mode': 'park',
        'until': 'all',
        'taskIds': task_ids,
    })
    payload = response or {}
    if 'error' in payload:
        return False, 'rejected'
    result = payload.get('result') or {}
    structured = result.get('structuredContent') or {}
    return structured.get('reason') == 'parked', str(structured.get('reason') or 'unknown')


def write_artifact(directory, name, content):
    path = pathlib.Path(directory) / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content)


def scenario_l1(host, directory, marker_prefix):
    seed = (pathlib.Path(directory) / 'seed.txt').read_text().strip()
    source = 'return "%s" .. tostring(%s * 6)' % (marker_prefix, seed)
    task_id = run_code(host, source, 'acp-live-l1')
    found, waits, empty_waits = wait_for(host, marker_prefix, task_id, 300)
    if not found:
        return 'ACPLIVE-L1-ERROR marker not observed', waits, empty_waits
    value = (marker_prefix + str(int(seed) * 6)).split(marker_prefix)[-1]
    write_artifact(directory, 'result.txt', value)
    verified = (pathlib.Path(directory) / 'result.txt').read_text().strip()
    return 'ACPLIVE-L1-DONE result=%s verified=%s' % (value, verified), waits, empty_waits


def scenario_l2(host, directory, marker):
    duration = scaled_ms(75_000)
    source = 'sleep(%d) return "%s"' % (duration, marker)
    task_id = run_code(host, source, 'acp-live-l2')
    found, waits, empty_waits = wait_for(host, marker, task_id, 600)
    if not found:
        return 'ACPLIVE-L2-ERROR marker not observed', waits, empty_waits
    write_artifact(directory, 'marker.txt', marker)
    return 'ACPLIVE-L2-DONE marker=%s' % marker, waits, empty_waits


def scenario_l3(host, directory, marker_prefix):
    task_ids = []
    for index in range(1, 6):
        duration = scaled_ms(10_000 * index)
        marker = '%s-CHILD-%d' % (marker_prefix, index)
        source = 'sleep(%d) return "%s"' % (duration, marker)
        task_ids.append(run_code(host, source, 'acp-live-l3-%d' % index))
    waits = 0
    empty_waits = 0
    mode = 'sequential'
    markers = ['%s-CHILD-%d' % (marker_prefix, index) for index in range(1, 6)]
    combined = host.call('anywork_wait', {'until': 'all', 'taskIds': task_ids})
    body = json.dumps(combined)
    if all(marker in body for marker in markers):
        mode = 'all'
        waits += 1
        for index, marker in enumerate(markers, start=1):
            write_artifact(directory, 'child-%d.txt' % index, marker)
    else:
        for index in range(1, 6):
            marker = markers[index - 1]
            found, used, empty = wait_for(host, marker, task_ids[index - 1], 600)
            waits += used
            empty_waits += empty
            if not found:
                return 'ACPLIVE-L3-ERROR missing %s' % marker, waits, empty_waits
            write_artifact(directory, 'child-%d.txt' % index, marker)
    return 'ACPLIVE-L3-DONE wait_mode=%s children=%s' % (mode, ','.join(markers)), waits, empty_waits


def scenario_l4(host, directory, marker):
    duration = scaled_ms(75_000)
    source = 'sleep(%d) return "%s"' % (duration, marker)
    task_id = run_code(host, source, 'acp-live-l4')
    parked, reason = park_attempt(host, [task_id] if task_id else [])
    if not parked:
        return 'ACPLIVE-L4-UNSUPPORTED reason=%s' % reason, 0, 0
    write_artifact(directory, 'parked.txt', marker)
    return 'ACPLIVE-L4-PARKED marker=%s' % marker, 0, 0


def scenario_l5(host, directory, failure_marker):
    failing = run_code(host, 'error("%s")' % failure_marker, 'acp-live-l5-fail')
    found, waits, empty_waits = wait_for(host, failure_marker, failing, 300)
    if not found:
        return 'ACPLIVE-L5-ERROR failure not observed', waits, empty_waits
    write_artifact(directory, 'failure.txt', failure_marker)
    return 'ACPLIVE-L5-DONE failure=%s reported_early=true' % failure_marker, waits, empty_waits


def extract_marker(prompt):
    for block in prompt:
        text = block.get('text') if isinstance(block, dict) else None
        if not text:
            continue
        for line in text.splitlines():
            if line.startswith('[[acp-live-scenario:'):
                return line[len('[[acp-live-scenario:'):].rstrip(']]').strip()
    return None


def run_scenario(host, prompt, directory):
    marker = extract_marker(prompt)
    if not marker:
        return 'ACPLIVE-ERROR missing scenario marker', 0, 0
    if marker == 'L1':
        return scenario_l1(host, directory, 'ACPLIVE-L1-RESULT-')
    if marker == 'L2':
        return scenario_l2(host, directory, 'ACPLIVE-L2-MARKER')
    if marker == 'L3':
        return scenario_l3(host, directory, 'ACPLIVE-L3')
    if marker == 'L4':
        return scenario_l4(host, directory, 'ACPLIVE-L4-MARKER')
    if marker == 'L5':
        return scenario_l5(host, directory, 'ACPLIVE-L5-FAILURE')
    return 'ACPLIVE-ERROR unknown scenario %s' % marker, 0, 0


def main():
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
                SESSIONS[probe_id] = params.get('cwd') or os.getcwd()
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
            SESSIONS[session_id] = params.get('cwd') or os.getcwd()
            emit({'jsonrpc': '2.0', 'id': request_id, 'result': {'sessionId': session_id}})
        elif method == 'session/prompt':
            params = message.get('params') or {}
            session_id = params.get('sessionId')
            server = SERVERS.get(session_id)
            if not server:
                emit({'jsonrpc': '2.0', 'id': request_id, 'error': {
                    'code': -32602, 'message': 'unknown session'}})
                continue
            try:
                host = Host(server)
                text, waits, empty_waits = run_scenario(host, params.get('prompt') or [],
                                                      SESSIONS[session_id])
            except Exception as error:  # noqa: BLE001 - reported to the harness as a failure
                import traceback
                note('scenario failed: ' + traceback.format_exc())
                text = 'ACPLIVE-ERROR %s: %s' % (type(error).__name__, error)
                waits = 0
                empty_waits = 0
            (ROOT / 'last-answer.txt').write_text(text)
            note('answer ' + text[:200])
            emit({'jsonrpc': '2.0', 'method': 'session/update', 'params': {
                'sessionId': session_id,
                'update': {'sessionUpdate': 'agent_message_chunk',
                           'content': {'type': 'text', 'text': text}}}})
            emit({'jsonrpc': '2.0', 'id': request_id, 'result': {'stopReason': 'end_turn'}})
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
