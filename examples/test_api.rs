//! A loopback chat server for trying the commands without an account.
use serde_json::{Value, json};
use tiny_http::{Header, Request, Response, Server};

pub fn listen() -> Server {
    Server::http("127.0.0.1:0").expect("a local port")
}

pub fn reply(request: Request, status: u16, body: Value, retry: Option<&str>) {
    let mut response = Response::from_string(body.to_string()).with_status_code(status);
    if let Some(seconds) = retry {
        response.add_header(Header::from_bytes("Retry-After", seconds).unwrap());
    }
    request.respond(response).unwrap();
}

pub fn answer(reason: &str, words: &str) -> Value {
    json!({
        "choices":[{"finish_reason":reason,"message":{"role":"assistant","content":words}}],
        "usage":{"prompt_tokens":12,"completion_tokens":5,"total_tokens":17}
    })
}

fn main() {
    let server = listen();
    println!("http://{}/v1", server.server_addr());
    for mut request in server.incoming_requests() {
        let body = match request.url() {
            "/v1/models" => json!({"data":[{"id":"echo","max_output_tokens":8000}]}),
            "/v1/chat/completions" => {
                let ask: Value = serde_json::from_reader(request.as_reader()).unwrap();
                let last = ask["messages"].as_array().unwrap().last().unwrap();
                answer("stop", last["content"].as_str().unwrap())
            }
            _ => {
                reply(request, 404, json!({"error":"unknown path"}), None);
                continue;
            }
        };
        reply(request, 200, body, None);
    }
}
