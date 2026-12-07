// Bez konzolového okna ve Windows (v ostrém sestavení).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    posta_lib::run()
}
