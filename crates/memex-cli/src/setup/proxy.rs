//! Reverse-proxy configuration templates (nginx and Apache).

/// Endpoints that stream (MCP, server-sent events): never buffered.
const STREAMING: [&str; 2] = ["/mcp", "/api/v1/events"];

/// Checks and normalizes a host name before it is written into
/// configuration files and command lines. Returns `None` when invalid.
pub fn normalize_domain(input: &str) -> Option<String> {
    let mut domain = input.trim().to_ascii_lowercase();
    for prefix in ["https://", "http://"] {
        if let Some(rest) = domain.strip_prefix(prefix) {
            domain = rest.to_string();
        }
    }
    let domain = domain.trim_end_matches('/').to_string();
    let label_ok = |label: &str| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let valid = domain.len() <= 253 && domain.contains('.') && domain.split('.').all(label_ok);
    valid.then_some(domain)
}

fn nginx_proxy_headers(indent: &str) -> String {
    [
        "proxy_http_version 1.1;",
        "proxy_set_header Host $host;",
        "proxy_set_header X-Real-IP $remote_addr;",
        "proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;",
        "proxy_set_header X-Forwarded-Proto $scheme;",
        "proxy_set_header X-Forwarded-Host $host;",
        "proxy_set_header Upgrade $http_upgrade;",
        "proxy_set_header Connection $memex_connection_upgrade;",
        "proxy_read_timeout 3600s;",
        "proxy_send_timeout 3600s;",
    ]
    .iter()
    .map(|line| format!("{indent}{line}\n"))
    .collect()
}

/// nginx site: plain HTTP on port 80 proxying to the local Memex server.
/// `certbot --nginx` later adds the HTTPS server block to this same file.
///
/// The IPv6 `listen` line is only written when the host has IPv6: nginx
/// refuses to start with it otherwise.
pub fn nginx_site(domain: &str, port: u16, ipv6: bool) -> String {
    let headers = nginx_proxy_headers("        ");
    let listen_v6 = if ipv6 { "    listen [::]:80;\n" } else { "" };
    let mut out = format!(
        "\
# Managed by Memex (`memex install`). Memex asks before overwriting this file
# and keeps a copy of the previous one as memex.conf.memex.bak.

map $http_upgrade $memex_connection_upgrade {{
    default upgrade;
    ''      close;
}}

server {{
    listen 80;
{listen_v6}    server_name {domain};

    client_max_body_size 64m;

    location / {{
        proxy_pass http://127.0.0.1:{port};
{headers}    }}
"
    );
    for path in STREAMING {
        out.push_str(&format!(
            "
    # Streaming endpoint: answer chunks must reach the client immediately.
    location {path} {{
        proxy_pass http://127.0.0.1:{port};
{headers}        proxy_buffering off;
        proxy_cache off;
    }}
"
        ));
    }
    out.push_str("}\n");
    out
}

/// Apache virtual host: plain HTTP on port 80 proxying to the local Memex
/// server. Needs `proxy`, `proxy_http`, `proxy_wstunnel`, `headers` and
/// `rewrite`. `certbot --apache` later creates the HTTPS virtual host from it.
pub fn apache_vhost(domain: &str, port: u16) -> String {
    let mut streaming = String::new();
    for path in STREAMING {
        streaming.push_str(&format!(
            "    ProxyPass {path} http://127.0.0.1:{port}{path} flushpackets=on timeout=3600\n"
        ));
    }
    format!(
        "\
# Managed by Memex (`memex install`). Memex asks before overwriting this file
# and keeps a copy of the previous one as memex.conf.memex.bak.

<VirtualHost *:80>
    ServerName {domain}

    ProxyRequests Off
    ProxyPreserveHost On
    # 64 MB, like the limit of the Memex server itself.
    LimitRequestBody 67108864

    RequestHeader set X-Forwarded-Proto expr=%{{REQUEST_SCHEME}}
    RequestHeader set X-Forwarded-Host expr=%{{HTTP_HOST}}

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{{HTTP:Upgrade}} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:{port}/$1 [P,L]

    # Streaming endpoints (MCP, server-sent events): flush immediately.
{streaming}
    ProxyPass / http://127.0.0.1:{port}/ timeout=3600
    ProxyPassReverse / http://127.0.0.1:{port}/
</VirtualHost>
"
    )
}
