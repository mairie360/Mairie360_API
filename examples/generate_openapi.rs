use mairie360_api::endpoints::swagger::ApiDoc;
use utoipa::OpenApi;

fn main() {
    match ApiDoc::openapi().to_json() {
        Ok(json) => println!("{}", json),
        Err(err) => eprintln!("Failed to generate the OpenAPI JSON: {}", err),
    }
}
