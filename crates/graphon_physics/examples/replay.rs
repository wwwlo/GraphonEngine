//! Раннер реплея `.grpl` (В2-12): проигрывает дамп ввода физики и
//! сверяет покадровые хэши состояния. Инструмент отладки «почему тело
//! улетело у пользователя»: дамп воспроизводится бит-в-бит на той же
//! платформе/компиляторе (уровень гарантии детерминизма ядра).
//!
//! usage: replay <file.grpl>

use std::process::ExitCode;

use graphon_physics::replay::{read_replay, replay};

fn main() -> ExitCode {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: replay <file.grpl>");
        return ExitCode::from(2);
    };
    let ops = match read_replay(&path) {
        Ok(ops) => ops,
        Err(e) => {
            eprintln!("не прочитан реплей {path}: {e}");
            return ExitCode::from(2);
        }
    };
    match replay(&ops) {
        Ok(n) => {
            println!(
                "OK: {n} шагов воспроизведены бит-в-бит ({} опов, {path})",
                ops.len()
            );
            ExitCode::SUCCESS
        }
        Err(d) => {
            eprintln!(
                "РАСХОЖДЕНИЕ: шаг {}, оп #{}: записанный хэш {:#018x}, \
                 полученный {:#018x}",
                d.step, d.op_index, d.expected, d.actual
            );
            ExitCode::FAILURE
        }
    }
}
