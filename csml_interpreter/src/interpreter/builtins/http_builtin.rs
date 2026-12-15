use crate::data::error_info::ErrorInfo;
use crate::data::position::Position;
use crate::data::primitive::{PrimitiveInt, PrimitiveObject, PrimitiveString, PrimitiveType};
use crate::data::{ast::Interval, csml_logs::*, ArgsType, Literal};
use crate::error_format::*;
use std::collections::HashMap;
use std::env;

use ureq::{
    http::Response,
    tls::TlsConfig,
    typestate::{WithBody, WithoutBody},
    Agent, Body, RequestBuilder,
};

////////////////////////////////////////////////////////////////////////////////
/// PRIVATE FUNCTIONS
////////////////////////////////////////////////////////////////////////////////

fn get_value<'lifetime, T: 'static>(
    key: &str,
    object: &'lifetime HashMap<String, Literal>,
    flow_name: &str,
    interval: Interval,
    error: &'static str,
) -> Result<&'lifetime T, ErrorInfo> {
    if let Some(literal) = object.get(key) {
        Literal::get_value::<T>(
            &literal.primitive,
            flow_name,
            interval,
            format!("'{}' {}", key, error),
        )
    } else {
        Err(gen_error_info(
            Position::new(interval, flow_name),
            format!("'{}' {}", key, error),
        ))
    }
}

fn set_http_error_info(
    response_info: &HashMap<String, Literal>,
    error_message: String,
    flow_name: &str,
    interval: Interval,
) -> ErrorInfo {
    let mut error = gen_error_info(Position::new(interval, flow_name), error_message);
    error.add_info_block(response_info.clone());

    error
}

fn get_request_info(response: &Response<Body>, interval: Interval) -> HashMap<String, Literal> {
    let mut response_info = HashMap::new();

    let status = PrimitiveInt::get_literal(response.status().as_u16() as i64, interval);
    response_info.insert("status".to_owned(), status);

    let headers =
        response
            .headers()
            .iter()
            .fold(HashMap::new(), |mut acc, (name, header)| {
                let key = name.as_str();
                if !acc.contains_key(key) {
                    if let Ok(header_str) = header.to_str() {
                        let value = PrimitiveString::get_literal(header_str, interval);
                        acc.insert(key.to_owned(), value);
                    }
                }
                acc
            });

    response_info.insert(
        "headers".to_owned(),
        PrimitiveObject::get_literal(&headers, interval),
    );

    response_info
}

pub fn get_ssl_state(object: &HashMap<String, Literal>) -> bool {
    match object.get("disable_ssl_verify") {
        Some(val) if val.primitive.get_type() == PrimitiveType::PrimitiveBoolean => {
            val.primitive.as_bool()
        }
        _ => false,
    }
}

////////////////////////////////////////////////////////////////////////////////
/// PUBLIC FUNCTIONS
////////////////////////////////////////////////////////////////////////////////

pub fn get_url(
    object: &HashMap<String, Literal>,
    flow_name: &str,
    interval: Interval,
) -> Result<String, ErrorInfo> {
    let url = &mut get_value::<String>("url", object, flow_name, interval, ERROR_HTTP_GET_VALUE)?
        .to_owned();

    if object.get("query").is_some() {
        let query = get_value::<HashMap<String, Literal>>(
            "query",
            object,
            flow_name,
            interval,
            ERROR_HTTP_GET_VALUE,
        )?;

        let length = query.len();
        if length > 0 {
            url.push_str("?");

            for (index, key) in query.keys().enumerate() {
                let value = match query.get(key) {
                    Some(val) => val.primitive.to_string(),
                    None => {
                        return Err(gen_error_info(
                            Position::new(interval, flow_name),
                            format!("'{}' {}", key, ERROR_HTTP_GET_VALUE),
                        ))
                    }
                };

                url.push_str(key);
                url.push_str("=");
                url.push_str(&value);

                if index + 1 < length {
                    url.push_str("&");
                }
            }
        }
    }

    Ok(url.to_owned())
}

#[derive(Debug)]
enum HttpRequest {
    WithoutBody(RequestBuilder<WithoutBody>),
    WithBody(RequestBuilder<WithBody>),
}

impl HttpRequest {
    fn header(self, key: &str, value: &str) -> Self {
        match self {
            Self::WithoutBody(req) => Self::WithoutBody(req.header(key, value)),
            Self::WithBody(req) => Self::WithBody(req.header(key, value)),
        }
    }

    fn send(self, body: Option<serde_json::Value>) -> Result<Response<Body>, ureq::Error> {
        match (self, body) {
            (Self::WithoutBody(req), Some(json)) => req.force_send_body().send_json(json),
            (Self::WithoutBody(req), None) => req.call(),
            (Self::WithBody(req), Some(json)) => req.send_json(json),
            (Self::WithBody(req), None) => req.send_empty(),
        }
    }
}

fn should_disable_ssl_verify(is_ssl_disable: bool) -> bool {
    matches!(
        env::var("DISABLE_SSL_VERIFY")
            .ok()
            .and_then(|v| v.parse::<bool>().ok()),
        Some(low_data) if low_data || is_ssl_disable
    )
}

fn get_http_agent(is_ssl_disable: bool) -> Agent {
    let mut config = Agent::config_builder().http_status_as_error(false);

    if should_disable_ssl_verify(is_ssl_disable) {
        config = config.tls_config(TlsConfig::builder().disable_verification(true).build());
    }

    config.build().new_agent()
}

fn get_http_request(
    method: &str,
    url: &str,
    flow_name: &str,
    interval: Interval,
    is_ssl_disable: bool,
) -> Result<HttpRequest, ErrorInfo> {
    let agent = get_http_agent(is_ssl_disable);

    let request = match method {
        "delete" => HttpRequest::WithoutBody(agent.delete(url)),
        "put" => HttpRequest::WithBody(agent.put(url)),
        "patch" => HttpRequest::WithBody(agent.patch(url)),
        "post" => HttpRequest::WithBody(agent.post(url)),
        "get" => HttpRequest::WithoutBody(agent.get(url)),
        _ => {
            return Err(gen_error_info(
                Position::new(interval, flow_name),
                ERROR_HTTP_UNKNOWN_METHOD.to_string(),
            ))
        }
    };

    Ok(request)
}

pub fn http_request(
    object: &HashMap<String, Literal>,
    method: &str,
    flow_name: &str,
    interval: Interval,
    is_app_call: bool,
) -> Result<(serde_json::Value, HashMap<String, Literal>), ErrorInfo> {
    let url = get_url(object, flow_name, interval)?;
    let is_ssl_disable = get_ssl_state(object);

    let header = get_value::<HashMap<String, Literal>>(
        "header",
        object,
        flow_name,
        interval,
        ERROR_HTTP_GET_VALUE,
    )?;

    let mut request = get_http_request(method, &url, flow_name, interval, is_ssl_disable)?;

    for key in header.keys() {
        let value = match header.get(key) {
            Some(val) => val.primitive.to_string(),
            None => {
                return Err(gen_error_info(
                    Position::new(interval, flow_name),
                    format!("'{}' {}", key, ERROR_HTTP_GET_VALUE),
                ))
            }
        };

        request = request.header(key, &value);
    }

    csml_logger(
        CsmlLog::new(
            None,
            Some(flow_name.to_string()),
            Some(interval.start_line),
            "Make Http call".to_string(),
        ),
        LogLvl::Info,
    );
    csml_logger(
        CsmlLog::new(
            None,
            Some(flow_name.to_string()),
            Some(interval.start_line),
            format!("Make Http call request info: {:?}", request),
        ),
        LogLvl::Debug,
    );

    let body = object.get("body").map(|b| b.primitive.to_json());
    match request.send(body) {
        Ok(response) => {
            let response_info = get_request_info(&response, interval);
            let status = response.status();

            if status.is_client_error() || status.is_server_error() {
                // if this function is call by the APP system hide the apps_endpoint for de error message
                let error_message = if is_app_call {
                    format!("Apps service: status code {}", status.as_u16())
                } else {
                    format!("{}: status code {}", url, status.as_u16())
                };

                csml_logger(
                    CsmlLog::new(
                        None,
                        Some(flow_name.to_string()),
                        Some(interval.start_line),
                        format!("Http call failed: {:?}", error_message),
                    ),
                    LogLvl::Error,
                );

                let mut error =
                    set_http_error_info(&response_info, error_message, flow_name, interval);

                let body = response
                    .into_body()
                    .read_to_string()
                    .unwrap_or_else(|_| {
                        "Invalid Response format, please send a json or a valid UTF-8 sequence"
                            .to_owned()
                    });

                error.add_info("body", PrimitiveString::get_literal(&body, interval));

                return Err(error);
            }

            match response.into_body().read_to_string() {
                Ok(string_value) => {
                    match serde_json::from_str::<serde_json::Value>(&string_value) {
                        Ok(json_value) => Ok((json_value, response_info)),
                        Err(_) => Ok((serde_json::json!(string_value), response_info)),
                    }
                }
                Err(err) => {
                    csml_logger(
                        CsmlLog::new(
                            None,
                            Some(flow_name.to_string()),
                            Some(interval.start_line),
                            format!("Http response Json parsing failed: {:?}", err),
                        ),
                        LogLvl::Error,
                    );
                    let mut error = set_http_error_info(
                        &response_info,
                        ERROR_FAIL_RESPONSE_JSON.to_owned(),
                        flow_name,
                        interval,
                    );

                    let error_body =
                        "Invalid Response format, please send a json or a valid UTF-8 sequence";
                    error.add_info("body", PrimitiveString::get_literal(error_body, interval));
                    Err(error)
                }
            }
        }
        Err(err) => {
            // if this function is call by the APP system hide the apps_endpoint for de error message
            let error_message = if is_app_call {
                "Apps service: error".to_string()
            } else {
                err.to_string()
            };

            csml_logger(
                CsmlLog::new(
                    None,
                    Some(flow_name.to_string()),
                    Some(interval.start_line),
                    format!("Http call failed: {:?}", error_message),
                ),
                LogLvl::Error,
            );

            Err(gen_error_info(
                Position::new(interval, flow_name),
                error_message,
            ))
        }
    }
}

pub fn http(args: ArgsType, flow_name: &str, interval: Interval) -> Result<Literal, ErrorInfo> {
    let mut http: HashMap<String, Literal> = HashMap::new();
    let mut header = HashMap::new();

    match args.get("url", 0) {
        Some(literal) if literal.primitive.get_type() == PrimitiveType::PrimitiveString => {
            header.insert(
                "Content-Type".to_owned(),
                PrimitiveString::get_literal("application/json", interval),
            );
            header.insert(
                "Accept".to_owned(),
                PrimitiveString::get_literal("application/json,text/*", interval),
            );
            header.insert(
                "User-Agent".to_owned(),
                PrimitiveString::get_literal("csml/v1", interval),
            );

            http.insert("url".to_owned(), literal.to_owned());
            http.insert(
                "method".to_owned(),
                PrimitiveString::get_literal("get", interval),
            );

            let lit_header = PrimitiveObject::get_literal(&header, interval);
            http.insert("header".to_owned(), lit_header);

            args.populate(
                &mut http,
                &["url", "header", "query", "body"],
                flow_name,
                interval,
            )?;

            let mut result = PrimitiveObject::get_literal(&http, interval);

            result.set_content_type("http");

            Ok(result)
        }
        _ => Err(gen_error_info(
            Position::new(interval, flow_name),
            ERROR_HTTP.to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::primitive::PrimitiveBoolean;

    #[test]
    fn get_request_info_extracts_status_and_headers() {
        let interval = Interval::default();
        let body = Body::builder().data("ok");
        let response = Response::builder()
            .status(201)
            .header("Content-Type", "application/json")
            .header("X-Custom", "first")
            .header("X-Custom", "second")
            .body(body)
            .unwrap();

        let info = get_request_info(&response, interval);
        assert_eq!(info.get("status").unwrap().primitive.to_json(), serde_json::json!(201));
        assert_eq!(
            info.get("headers").unwrap().primitive.to_json(),
            serde_json::json!({
                "content-type": "application/json",
                "x-custom": "first"
            })
        );
    }

    #[test]
    fn get_http_request_supports_methods_and_ssl_disable() {
        let interval = Interval::default();

        for method in ["get", "post", "put", "patch", "delete"] {
            let req = get_http_request(method, "https://example.com", "flow", interval, false);
            assert!(req.is_ok(), "method {} should succeed", method);
        }

        let unknown = get_http_request("trace", "https://example.com", "flow", interval, false);
        assert!(unknown.is_err());

        let _agent_default = get_http_agent(false);
        let _agent_no_verify = get_http_agent(true);

        let mut ssl_obj = HashMap::new();
        ssl_obj.insert(
            "disable_ssl_verify".to_owned(),
            PrimitiveBoolean::get_literal(true, interval),
        );
        assert!(get_ssl_state(&ssl_obj));
    }
}
