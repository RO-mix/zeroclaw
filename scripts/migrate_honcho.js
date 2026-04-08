const http = require('http');

const HONCHO_URL = 'http://localhost:8000/v3';

async function fetchJSON(url, method = 'GET', body = null) {
    return new Promise((resolve, reject) => {
        const options = {
            method,
            headers: { 'Content-Type': 'application/json' },
        };
        const req = http.request(url, options, (res) => {
            let data = '';
            res.on('data', (chunk) => data += chunk);
            res.on('end', () => {
                if (res.statusCode >= 400) reject(new Error(`HTTP ${res.statusCode}: ${data}`));
                else resolve(data ? JSON.parse(data) : null);
            });
        });
        req.on('error', reject);
        if (body) req.write(JSON.stringify(body));
        req.end();
    });
}

async function migrate() {
    const args = process.argv.slice(2);
    const fromIdx = args.indexOf('--from');
    const toIdx = args.indexOf('--to');

    if (fromIdx === -1 || toIdx === -1) {
        console.log('Usage: node migrate_honcho.js --from <old_ws> --to <new_ws>');
        return;
    }

    const fromWs = args[fromIdx + 1];
    const toWs = args[toIdx + 1];

    console.log(`🚀 Migrating memory from [${fromWs}] to [${toWs}]...`);

    try {
        // 1. Ensure target workspace exists
        await fetchJSON(`${HONCHO_URL}/workspaces`, 'POST', { id: toWs }).catch(err => {
            if (!err.message.includes('405') && !err.message.includes('409')) throw err;
        });

        // 2. Get all sessions from old workspace
        console.log(`  🔍 Fetching sessions from ${fromWs}...`);
        const sessions = await fetchJSON(`${HONCHO_URL}/workspaces/${fromWs}/sessions`).catch(err => {
            console.warn(`  ⚠️ Could not fetch sessions from ${fromWs}: ${err.message}`);
            return { items: [] };
        });
        
        for (const session of sessions.items || []) {
            console.log(`  📦 Migrating session: ${session.id}`);
            
            // Create session in new workspace
            await fetchJSON(`${HONCHO_URL}/workspaces/${toWs}/sessions`, 'POST', { id: session.id }).catch(() => {});

            // Get messages from old session
            const messages = await fetchJSON(`${HONCHO_URL}/workspaces/${fromWs}/sessions/${session.id}/messages`);
            
            if (messages.items && messages.items.length > 0) {
                // Ensure peers exist in new workspace
                const peers = [...new Set(messages.items.map(m => m.peer_id))];
                for (const peer of peers) {
                    await fetchJSON(`${HONCHO_URL}/workspaces/${toWs}/peers`, 'POST', { id: peer }).catch(() => {});
                }

                // Ingest messages into new session
                const payload = {
                    messages: messages.items.map(m => ({
                        content: m.content,
                        peer_id: m.peer_id,
                        metadata: m.metadata
                    }))
                };
                await fetchJSON(`${HONCHO_URL}/workspaces/${toWs}/sessions/${session.id}/messages`, 'POST', payload);
            }
        }

        console.log('✅ Migration completed successfully!');
    } catch (e) {
        console.error('❌ Migration failed:', e.message);
    }
}

migrate();
