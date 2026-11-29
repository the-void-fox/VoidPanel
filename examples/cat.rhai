// Погладь котика: проведи пальцем по кнопкам под ним (5→9 или 9→5) — он замурлычет.
// Одно нажатие на котика работает как раньше: будит панель или уводит на главную.
//
// Подключение: scripts = ["cat.rhai"] в config.toml (путь — от папки конфига).
// Котик — растяжка на странице PAGE, как в config.example.toml. Если он у тебя
// на других кнопках, поправь ROW, CAT и HAPPY: частей в каждом кадре HAPPY
// столько же, сколько мест в CAT.

const PAGE = "sleep";                          // страница с котиком
const ROW = [5, 6, 7, 8, 9];                   // по этим кнопкам гладят
const CAT = [5, 6, 7, 8, 9];                   // все места котика-растяжки
const HAPPY = ["≽ ^≧ ⩊ ≦^ ≼", "≽ ^˘ ⩊ ˘^ ≼"];  // мурлычет: два кадра по очереди
const HEART = 2;                               // где появится сердечко
const TAP = "main";                            // куда ведёт нажатие, если панель не спит

fn on_press(key) {
    if page() != global::PAGE || !global::ROW.contains(key) {
        return false;                          // не котик — всё как обычно
    }
    cancel(this.tap);
    if swipe(global::ROW, 3, 1200) {           // три кнопки подряд за 1,2 с — гладят
        this.purr();
    } else {
        // Может, это начало поглаживания: полсекунды ждём, прежде чем считать нажатием.
        this.tap = after(500, "tap");
    }
    true                                       // нажатие съедено: дальше решает котик
}

fn tap() {
    if sleeping() { wake(); } else { page(global::TAP); }
}

fn purr() {
    span(global::CAT, #{ text: global::HAPPY, delays: [0.35, 0.35] });
    set(global::HEART, #{ text: "♡", size: 44 });
    cancel(this.calm);
    this.calm = after(4000, "calm");           // помурлычет и успокоится
}

fn calm() {
    reset();                                   // котик и сердечко — снова как в конфиге
}
