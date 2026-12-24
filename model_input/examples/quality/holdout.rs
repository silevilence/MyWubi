//! Independent, authored chronological replay for the frozen ranking policy.
//! Do not use these inputs to tune scores, thresholds or model selection.
const ROUTINES: [(&str, &str); 20] = [
    ("猫粮放在", "橱柜"),
    ("进门记得", "换鞋"),
    ("跑步先做", "热身"),
    ("骑车记得戴", "头盔"),
    ("出发前看", "路况"),
    ("包裹先放", "门卫室"),
    ("给花浇点", "水"),
    ("阳台种了", "薄荷"),
    ("晚饭后去", "河边"),
    ("预约周三的", "球场"),
    ("周六带上", "相机"),
    ("照片存到", "硬盘"),
    ("电梯到了", "一楼"),
    ("到站请带好", "行李"),
    ("煮汤加点", "姜片"),
    ("床单晒在", "阳台"),
    ("这周练习", "蛙泳"),
    ("早餐准备", "燕麦"),
    ("收工前关掉", "电源"),
    ("雨天别忘了", "带伞"),
];

fn routine(index: usize, round: usize) -> (&'static str, &'static str) {
    let (left, word) = ROUTINES[index];
    let target = match (index, round) {
        (5, 11..) => "驿站",
        (11, 11..) => "云盘",
        _ => word,
    };
    (left, target)
}

// Familiar endings, paraphrases without matching suffixes and unseen words.
// Every test context here appears once, including across earlier windows.
const NEW_CONTEXTS: [(&str, &str); 50] = [
    ("剩下的猫粮放在", "橱柜"),
    ("回家第一件事就是", "换鞋"),
    ("爬山之前也要做", "热身"),
    ("过马路前先看", "路况"),
    ("把退货送到", "驿站"),
    ("有空给花浇点", "水"),
    ("小院里种了", "薄荷"),
    ("去桥下的", "河边"),
    ("集合地点在", "球场"),
    ("请提前系好", "安全带"),
    ("外出骑车记得戴", "头盔"),
    ("周日也带上", "相机"),
    ("把原图存到", "云盘"),
    ("楼下大厅在", "一楼"),
    ("下车别忘了取", "行李"),
    ("鱼汤里放几片", "姜片"),
    ("衣服晒在", "阳台"),
    ("游泳课上先学", "蛙泳"),
    ("这碗粥里加了", "燕麦"),
    ("小区里新开了", "书店"),
    ("维修之前请关掉", "电源"),
    ("预报有雨，出门记得", "带伞"),
    ("这些碗筷收进", "橱柜"),
    ("孩子进门记得", "换鞋"),
    ("比赛开始前要充分", "热身"),
    ("骑车一定要戴好", "头盔"),
    ("查一下高速", "路况"),
    ("快递员说包裹先放", "驿站"),
    ("帮忙倒杯", "水"),
    ("新年", "快乐"),
    ("饮料里加几片", "薄荷"),
    ("今晚一起去", "河边"),
    ("想订周六的", "球场"),
    ("拍照要用的", "相机"),
    ("整理完的照片存到", "云盘"),
    ("我们在", "一楼"),
    ("换乘时请带好", "行李"),
    ("厨房还有几片", "姜片"),
    ("新房有个大", "阳台"),
    ("空气", "质量"),
    ("今天的训练项目是", "蛙泳"),
    ("早饭煮点", "燕麦"),
    ("最后走的人关掉", "电源"),
    ("要下雨了，出门别忘了", "带伞"),
    ("我把猫粮放在", "橱柜"),
    ("刚锻炼完，先喝点", "水"),
    ("这周末带上", "相机"),
    ("大巴到站请带好", "行李"),
    ("不用的被子晒在", "阳台"),
    ("垃圾", "分类"),
];

pub(super) fn record(mut commit: impl FnMut(&str, &str)) {
    for round in 0..15 {
        for index in 0..ROUTINES.len() {
            let (left, target) = routine(index, round);
            commit(left, target);
        }
    }
    // Keep a validation window to match the original replay workload. It is
    // measured for parity, never passed to calibration or model fitting.
    for speaker in ["邻居", "爸爸", "老师", "妈妈", "朋友"] {
        for i in 0..8 {
            let (left, target) = routine(i, 15);
            commit(left, target);
        }
        commit("晚饭后去", "超市");
        commit("预约周三的", "餐厅");
        for i in 10..20 {
            let (left, target) = routine(i, 15);
            commit(&format!("{speaker}说，{left}"), target);
        }
    }
    for novel in NEW_CONTEXTS.as_chunks::<10>().0 {
        for i in 8..16 {
            let (left, target) = routine(i, 15);
            commit(left, target);
        }
        commit("包裹先放", "门卫室");
        commit("收工前关掉", "空调");
        for &(left, target) in novel {
            commit(left, target);
        }
    }
}
