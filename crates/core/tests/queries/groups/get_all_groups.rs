use crate::common::{get_pool, get_raw_pool, own_db_url};
use core_api::database::groups::get_all_groups::GetAllGroupsQueryView;
use core_api::database::groups::get_group::Group;
use core_api::endpoints::pagination::PageQuery;

#[tokio::test]
async fn mair_1508_get_all_groups_reads_every_group_page_by_page() {
    let pool = get_pool().await;
    let raw = get_raw_pool(own_db_url().await).await;
    let expected: Vec<i32> = sqlx::query_scalar("SELECT id FROM groups ORDER BY name, id")
        .fetch_all(&raw)
        .await
        .unwrap();
    assert!(!expected.is_empty(), "the template seeds a group");

    let view = GetAllGroupsQueryView::new(PageQuery::new(500, 0));
    assert_eq!(view.to_string(), "GetAllGroups: limit = 500, offset = 0");
    let groups: Vec<Group> = pool.fetch_all(&view).await.unwrap();
    assert_eq!(groups.iter().map(Group::id).collect::<Vec<_>>(), expected);

    let past_the_end = PageQuery::new(500, u64::try_from(expected.len()).unwrap());
    let groups: Vec<Group> = pool
        .fetch_all(&GetAllGroupsQueryView::new(past_the_end))
        .await
        .unwrap();
    assert!(groups.is_empty());
}
