use super::*;

#[test]
fn an_empty_id_list_gives_the_properties_of_all_menu_items() {
    struct Replies(std::cell::RefCell<Vec<Packet>>);
    impl dbus::channel::Sender for Replies {
        fn send(&self, reply: Packet) -> Result<u32, ()> {
            self.0.borrow_mut().push(reply);
            Ok(0)
        }
    }
    let (path, iface) = ("/Menu", "com.canonical.dbusmenu");
    let mut crossroads = Crossroads::new();
    let menu = crossroads.register(iface, add_menu);
    crossroads.insert(path, &[menu], tokio::sync::mpsc::unbounded_channel().0);
    let call = Packet::new_method_call("a.b", path, iface, "GetGroupProperties");
    let mut call = call
        .expect("a call")
        .append2(Ids::new(), Vec::<String>::new());
    call.set_serial(1);
    let replies = Replies(Default::default());
    assert!(crossroads.handle_message(call, &replies).is_ok());
    let items: Vec<(i32, PropMap)> = replies.0.borrow()[0].read1().expect("the properties");
    let ids: Vec<i32> = items.iter().map(|item| item.0).collect();
    assert_eq!(ids, (0..=MENU.len() as i32).collect::<Vec<_>>());
}
