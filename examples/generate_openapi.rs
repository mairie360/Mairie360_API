use mairie360_api::endpoints::swagger::ApiDoc;

fn main() {
    println!("{}", ApiDoc::openapi());
}
