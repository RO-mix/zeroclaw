const http = require('http');

const HONCHO_URL = 'http://localhost:8000/v3';
const DEFAULT_WORKSPACE = 'gemini_cli_space';
const DEFAULT_SESSION = 'session_001';
const DEFAULT_USER_PEER = 'user';
const DEFAULT_AGENT_PEER = 'gemini_agent';

async function fetchJSON(url, method = 'GET', body = null) {
  return new Promise((resolve, reject) => {
    const parsedUrl = new URL(url);
    const options = {
      hostname: parsedUrl.hostname,
      port: parsedUrl.port,
      path: parsedUrl.pathname + parsedUrl.search,
      method: method,
      headers: {
        'Content-Type': 'application/json',
      },
    };

    const req = http.request(options, (res) => {
      let data = '';
      res.on('data', (chunk) => {
        data += chunk;
      });
      res.on('end', () => {
        try {
          if (res.statusCode >= 200 && res.statusCode < 300) {
            resolve(JSON.parse(data));
          } else {
            resolve({ error: true, status: res.statusCode, details: data });
          }
        } catch (e) {
          resolve({ error: true, message: 'Failed to parse JSON', details: data });
        }
      });
    });

    req.on('error', (e) => {
      resolve({ error: true, message: e.message });
    });

    if (body) {
      req.write(JSON.stringify(body));
    }
    req.end();
  });
}

async function isHonchoOnline() {
  const result = await fetchJSON('http://localhost:8000/', 'GET');
  return !result.error || result.status === 404; // 404 means server is up but root has no handler
}

async function ingest(content, peer_id = DEFAULT_USER_PEER) {
  if (!(await isHonchoOnline())) return { status: 'skipped', reason: 'Honcho is offline' };
  const url = `${HONCHO_URL}/workspaces/${DEFAULT_WORKSPACE}/sessions/${DEFAULT_SESSION}/messages`;
  return fetchJSON(url, 'POST', { messages: [{ content, peer_id }] });
}

async function retrieve(query = null, tokens = 2000) {
  if (!(await isHonchoOnline())) return { status: 'skipped', reason: 'Honcho is offline' };
  let url = `${HONCHO_URL}/workspaces/${DEFAULT_WORKSPACE}/sessions/${DEFAULT_SESSION}/context?tokens=${tokens}&summary=true&peer_target=${DEFAULT_USER_PEER}&max_conclusions=10`;
  if (query) {
    url += `&search_query=${encodeURIComponent(query)}&search_top_k=5`;
  }
  const result = await fetchJSON(url, 'GET');
  if (result.error) return result;

  return {
    summary: result.summary || "No summary available.",
    user_facts: result.peer_card || [],
    relevant_conclusions: result.conclusions || [],
    recent_history: (result.messages || []).map(m => `${m.peer_id}: ${m.content}`)
  };
}

async function chat(query, reasoning = 'low') {
  if (!(await isHonchoOnline())) return { status: 'skipped', reason: 'Honcho is offline' };
  const url = `${HONCHO_URL}/workspaces/${DEFAULT_WORKSPACE}/sessions/${DEFAULT_SESSION}/peers/${DEFAULT_AGENT_PEER}/chat`;
  return fetchJSON(url, 'POST', { query, reasoning_level: reasoning });
}

async function setup() {
  if (!(await isHonchoOnline())) return { status: 'skipped', reason: 'Honcho is offline' };
  await fetchJSON(`${HONCHO_URL}/workspaces`, 'POST', { id: DEFAULT_WORKSPACE });
  for (const peer of [DEFAULT_USER_PEER, DEFAULT_AGENT_PEER]) {
    await fetchJSON(`${HONCHO_URL}/workspaces/${DEFAULT_WORKSPACE}/peers`, 'POST', { id: peer });
  }
  await fetchJSON(`${HONCHO_URL}/workspaces/${DEFAULT_WORKSPACE}/sessions`, 'POST', { id: DEFAULT_SESSION });
  return { status: 'setup complete' };
}

async function main() {
  const args = process.argv.slice(2);
  const command = args[0];

  try {
    let result;
    if (command === 'ingest') {
      result = await ingest(args[1]);
    } else if (command === 'retrieve') {
      const queryIdx = args.indexOf('--query');
      const query = queryIdx !== -1 ? args[queryIdx + 1] : null;
      result = await retrieve(query);
    } else if (command === 'chat') {
      result = await chat(args[1]);
    } else if (command === 'setup') {
      result = await setup();
    } else {
      result = { error: true, message: 'Unknown command. Use ingest, retrieve, chat, or setup.' };
    }
    console.log(JSON.stringify(result, null, 2));
  } catch (e) {
    console.log(JSON.stringify({ error: true, message: e.message }));
  }
}

main();
