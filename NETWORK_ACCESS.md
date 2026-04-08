# Honcho Compose Network Access Configuration

## Summary of Changes

Your `docker-compose.prod.yml` has been updated to make Honcho (zeroclaw daemon) accessible over the network through multiple methods:

### 1. **Direct Port Access (Immediate)**
Access Honcho directly on your network:
- **Gateway API**: `http://<your-machine-ip>:42617`
- **REST API**: `http://<your-machine-ip>:8080`

Example from another machine on your network:
```bash
curl http://192.168.x.x:42617/status
curl http://192.168.x.x:8080/api/health
```

### 2. **Docker Compose Service Networking**
Within the Docker network (`zeroclaw_net`), containers can resolve Honcho by name:
- **Service hostname**: `zeroclaw` or `honcho` or `zeroclaw-daemon`
- **Network**: `zeroclaw_zeroclaw_net` (bridge, subnet: `172.26.0.0/16`)
- **Container IP**: `172.26.0.2`

Example from another container:
```bash
docker exec <container> curl http://zeroclaw:42617
```

### 3. **Traefik Reverse Proxy (Domain-based routing)**
A Traefik reverse proxy has been added for advanced routing:
- **Traefik Dashboard**: `http://localhost:8081` or `http://<your-machine-ip>:8081`
- **Gateway Route**: `http://<your-machine-ip>/gateway` (routes to port 42617)
- **API Route**: `http://<your-machine-ip>/api` (routes to port 8080)

Traefik labels are configured for:
- Path-prefix routing (`/gateway`, `/api`)
- Host-based routing (configure your DNS or hosts file)

Example hosts file entries (for Windows: `C:\Windows\System32\drivers\etc\hosts`):
```
127.0.0.1       zeroclaw.localhost
127.0.0.1       api.zeroclaw.localhost
127.0.0.1       traefik.localhost
```

## Network Architecture

```
┌─────────────────────────────────────────────────────────────┐
│                   Docker Host Machine                        │
│                                                              │
│  ┌──────────────────────────────────────────────────────┐  │
│  │           zeroclaw_net (bridge network)              │  │
│  │              subnet: 172.26.0.0/16                   │  │
│  │                                                      │  │
│  │  ┌──────────────────┐  ┌──────────────────┐         │  │
│  │  │ zeroclaw-daemon  │  │ zeroclaw-traefik │         │  │
│  │  │   (172.26.0.2)   │  │  (172.26.0.5)    │         │  │
│  │  │                  │  │                  │         │  │
│  │  │ :42617 (gateway) │  │ :80 (HTTP)       │         │  │
│  │  │ :8080  (API)     │  │ :443 (HTTPS)     │         │  │
│  │  │                  │  │ :8081 (Dashboard)│         │  │
│  │  └──────────────────┘  └──────────────────┘         │  │
│  │                                                      │  │
│  │  ┌──────────────────┐  ┌──────────────────┐         │  │
│  │  │  qdrant_zero     │  │  zeroclaw-grafeo │         │  │
│  │  │  (172.26.0.3)    │  │  (172.26.0.4)    │         │  │
│  │  │                  │  │                  │         │  │
│  │  │ :6333 (API)      │  │ :7474 (API)      │         │  │
│  │  │ :6334 (gRPC)     │  │                  │         │  │
│  │  └──────────────────┘  └──────────────────┘         │  │
│  └──────────────────────────────────────────────────────┘  │
│                                                              │
│  Host Port Mappings:                                        │
│    42617 → zeroclaw-daemon:42617                           │
│    8080  → zeroclaw-daemon:8080                            │
│    6444  → qdrant_zero:6333                                │
│    6443  → qdrant_zero:6334                                │
│    7474  → zeroclaw-grafeo:7474                            │
│    80    → traefik:80                                       │
│    443   → traefik:443                                      │
│    8081  → traefik:8080 (dashboard)                         │
└─────────────────────────────────────────────────────────────┘

External Machines on Network:
   http://<host-ip>:42617  →  zeroclaw gateway
   http://<host-ip>:8080   →  zeroclaw API
   http://<host-ip>:8081   →  traefik dashboard
```

## Configuration Details

### Zeroclaw Service Updates
- **Network aliases**: `zeroclaw`, `honcho`, `zeroclaw-daemon` (pick any to reference)
- **Ports exposed**: 42617 (gateway), 8080 (API)
- **Traefik labels**: Automatic routing rules configured
- **Environment variables**: Already set to bind on `0.0.0.0` for public access

### New Traefik Service
- **Image**: `traefik:v3.1`
- **Features**:
  - Docker provider (auto-discovers services with labels)
  - HTTP/HTTPS entrypoints
  - Insecure API for dashboard (production: use certificates)
  - Port 80/443 for routing, 8081 for dashboard

### Network Configuration
- **Driver**: Bridge (default, supports host-to-container and container-to-container)
- **Subnet**: `172.26.0.0/16` (customized to avoid conflicts)
- **Bridge name**: `br-zeroclaw` (visible on host)

## Accessing Honcho from External Machines

### Method 1: Direct IP Access (Recommended for Local Network)
From any machine on your network:
```bash
# Gateway (handles paired sessions)
curl http://<your-host-ip>:42617

# REST API
curl http://<your-host-ip>:8080
```

Find your machine IP:
- **Windows**: `ipconfig` → Look for IPv4 Address (e.g., 192.168.1.100)
- **Linux/Mac**: `hostname -I` or `ifconfig`

### Method 2: Traefik Proxy (For Path/Host-based Routing)
```bash
# Via Traefik dashboard
http://<your-host-ip>:8081

# Via gateway route
http://<your-host-ip>/gateway

# Via API route
http://<your-host-ip>/api
```

### Method 3: DNS/Hostnames (For Local Development)
1. Edit your machine's hosts file:
   - **Windows**: `C:\Windows\System32\drivers\etc\hosts`
   - **Linux/Mac**: `/etc/hosts`

2. Add (replace `192.168.1.100` with your actual IP):
```
192.168.1.100   zeroclaw.localhost
192.168.1.100   api.zeroclaw.localhost
192.168.1.100   traefik.localhost
```

3. Access via hostname:
```bash
curl http://zeroclaw.localhost:42617
curl http://api.zeroclaw.localhost:8080
curl http://traefik.localhost:8081
```

## Firewall Considerations

Ensure these ports are accessible (Windows Defender or third-party firewall):
- **42617** (Gateway)
- **8080** (API)
- **8081** (Traefik Dashboard)
- **80, 443** (If using Traefik routing)

### Windows Firewall
```powershell
# Allow port 42617
netsh advfirewall firewall add rule name="Zeroclaw Gateway" dir=in action=allow protocol=tcp localport=42617

# Allow port 8080
netsh advfirewall firewall add rule name="Zeroclaw API" dir=in action=allow protocol=tcp localport=8080

# Allow port 8081 (Traefik)
netsh advfirewall firewall add rule name="Traefik Dashboard" dir=in action=allow protocol=tcp localport=8081
```

## Monitoring and Debugging

### Check Running Containers
```bash
docker compose -f docker-compose.prod.yml ps
```

### View Container Logs
```bash
docker compose -f docker-compose.prod.yml logs -f zeroclaw
docker compose -f docker-compose.prod.yml logs -f traefik
```

### Test Network Connectivity
```bash
# From host machine
curl http://localhost:42617
curl http://localhost:8080

# Between containers
docker exec zeroclaw-traefik ping -c 1 zeroclaw-daemon
```

### Traefik Configuration Debug
- Traefik Dashboard: `http://localhost:8081/dashboard/` (shows all routes)
- Service detection: Check if zeroclaw service is registered with Traefik labels

## Production Considerations

For production deployment:
1. **SSL/TLS**: Configure Traefik with certificates (acme provider or file-based)
2. **Authentication**: Add middleware to Traefik labels for authentication
3. **Rate Limiting**: Use Traefik middleware for rate limiting
4. **Logging**: Update Traefik logs to file instead of stdout
5. **DNS**: Use proper DNS records instead of hosts file entries

Example production Traefik labels:
```yaml
labels:
  - "traefik.enable=true"
  - "traefik.http.routers.zeroclaw-gateway.rule=Host(`zeroclaw.yourdomain.com`)"
  - "traefik.http.routers.zeroclaw-gateway.tls=true"
  - "traefik.http.routers.zeroclaw-gateway.tls.certresolver=letsencrypt"
  - "traefik.http.services.zeroclaw-gateway.loadbalancer.server.port=42617"
```

## Quick Reference

| Access Method | URL | Use Case |
|---|---|---|
| Direct Gateway | `http://<ip>:42617` | Internal network, testing |
| Direct API | `http://<ip>:8080` | Internal network, testing |
| Traefik Gateway | `http://<ip>/gateway` | Unified routing, public IP |
| Traefik API | `http://<ip>/api` | Unified routing, public IP |
| Traefik Dashboard | `http://<ip>:8081` | Monitoring, route inspection |
| Container DNS | `zeroclaw:42617` | Inter-container communication |
| Hostname (local) | `http://zeroclaw.localhost:42617` | Development, local machine |

## Testing

After deployment, verify access:

```bash
# Test from host
curl -v http://localhost:42617
curl -v http://localhost:8080
curl -v http://localhost:8081/dashboard/

# Test from external machine (replace <ip> with your host IP)
curl -v http://<ip>:42617
curl -v http://<ip>:8080
curl -v http://<ip>:8081

# Check Traefik configuration
curl http://localhost:8081/api/providers/docker/status

# View all routes
curl http://localhost:8081/api/http/routers
```

## Troubleshooting

**Problem**: Cannot connect from external machine  
**Solution**: 
- Verify machine IP: `ipconfig` (Windows) or `hostname -I` (Linux)
- Check firewall rules: Ensure ports are open in Windows Defender or third-party firewall
- Test from localhost first: `curl http://localhost:42617`

**Problem**: Traefik not discovering zeroclaw service  
**Solution**:
- Check Docker socket mount in traefik service
- Verify zeroclaw service has `traefik.enable=true` label
- Inspect Traefik logs: `docker logs zeroclaw-traefik`

**Problem**: DNS resolution failing  
**Solution**:
- Verify hosts file entries on client machine
- Use IP directly instead of hostname: `http://192.168.x.x:42617`
- Check Docker network connectivity: `docker network inspect zeroclaw_zeroclaw_net`

---

**Updated**: 2026-04-05  
**Compose Version**: 5.1.1  
**Zeroclaw Daemon IP**: 172.26.0.2  
**Traefik IP**: 172.26.0.5
