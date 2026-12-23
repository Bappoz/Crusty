//! Gerador de programas C aleatórios sem comportamento indefinido.
//!
//! O programa só depende da semente, então uma falha é reproduzível. Divisores
//! nunca são zero, deslocamentos cabem no tipo, índices são mascarados, laços têm
//! fim e expressões não têm efeito colateral cuja ordem o C deixe em aberto.

use std::fmt::Write;

const INTS: [(&str, &str); 8] = [
    ("char", "%d"),
    ("unsigned char", "%d"),
    ("short", "%d"),
    ("unsigned short", "%d"),
    ("int", "%d"),
    ("unsigned int", "%u"),
    ("long", "%ld"),
    ("unsigned long", "%lu"),
];

pub struct Generator {
    state: u64,
    out: String,
    /// Variáveis inteiras visíveis e que podem ser escritas.
    ints: Vec<(String, usize)>,
    doubles: Vec<String>,
    /// Contadores de laço: visíveis, mas só para leitura.
    counters: Vec<String>,
    functions: usize,
    names: usize,
    indent: usize,
}

pub fn program(seed: u64) -> String {
    let mut generator = Generator {
        state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
        out: String::from("#include <stdio.h>\n\n"),
        ints: Vec::new(),
        doubles: Vec::new(),
        counters: Vec::new(),
        functions: 0,
        names: 0,
        indent: 0,
    };
    generator.build();
    generator.out
}

impl Generator {
    fn below(&mut self, limit: usize) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % limit
    }

    fn line(&mut self, text: impl AsRef<str>) {
        let _ = writeln!(self.out, "{}{}", "    ".repeat(self.indent), text.as_ref());
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.names += 1;
        format!("{prefix}{}", self.names)
    }

    fn build(&mut self) {
        self.line("struct Pair { char tag; long wide; int small[3]; double real; };");
        self.line("struct Pair shared;");
        self.line("int table[8] = {3, -1, 4, 1, -5, 9, 2, 6};");
        for _ in 0..2 {
            let ty = self.below(INTS.len());
            let name = self.fresh("g");
            let value = self.below(200);
            self.line(format!("{} {name} = {value};", INTS[ty].0));
            self.ints.push((name, ty));
        }
        let globals = self.ints.clone();

        for id in 0..3 {
            let ret = self.below(INTS.len());
            let (a, b) = (self.below(INTS.len()), self.below(INTS.len()));
            self.line(format!(
                "\n{} f{id}({} a, {} b, double d) {{",
                INTS[ret].0, INTS[a].0, INTS[b].0
            ));
            self.indent += 1;
            // Funções não escrevem em globais: podem aparecer em expressões.
            self.ints = vec![("a".to_string(), a), ("b".to_string(), b)];
            self.doubles = vec!["d".to_string()];
            self.locals();
            for _ in 0..1 + self.below(3) {
                self.statement(2);
            }
            let value = self.int_expr(2);
            self.line(format!("return {value};"));
            self.indent -= 1;
            self.line("}");
            self.functions += 1;
        }

        self.line("\nint main() {");
        self.indent += 1;
        self.ints = globals;
        self.doubles = Vec::new();
        self.line("struct Pair pair = {1, 2, {3, 4, 5}, 0.5};");
        self.line("struct Pair *at = &pair;");
        self.line("int local[8];");
        self.line("for (int i = 0; i < 8; i++) local[i] = table[7 - i] * i;");
        self.locals();
        for _ in 0..5 + self.below(5) {
            self.statement(3);
        }
        self.line("shared = pair;");
        for target in ["shared.tag", "pair.small[1]", "at->small[2]"] {
            self.line(format!("printf(\"%d\\n\", {target});"));
        }
        self.line("printf(\"%ld %.6f\\n\", shared.wide, at->real);");
        self.line("for (int i = 0; i < 8; i++) printf(\"%d %d,\", local[i], table[i]);");
        for (name, ty) in self.ints.clone() {
            self.line(format!("printf(\"{name}={}\\n\", {name});", INTS[ty].1));
        }
        for name in self.doubles.clone() {
            self.line(format!("printf(\"{name}=%.10g\\n\", {name});"));
        }
        let value = self.int_expr(1);
        self.line(format!("return ({value}) & 127;"));
        self.indent -= 1;
        self.line("}");
    }

    fn locals(&mut self) {
        for _ in 0..2 + self.below(3) {
            let ty = self.below(INTS.len());
            let value = self.int_expr(1);
            let name = self.fresh("v");
            self.line(format!("{} {name} = {value};", INTS[ty].0));
            self.ints.push((name, ty));
        }
        let value = self.double_expr(1);
        let name = self.fresh("r");
        self.line(format!("double {name} = {value};"));
        self.doubles.push(name);
    }

    fn block(&mut self, depth: usize) {
        let visible = (self.ints.len(), self.doubles.len());
        self.indent += 1;
        if self.below(4) == 0 {
            self.locals();
        }
        for _ in 0..1 + self.below(3) {
            self.statement(depth - 1);
        }
        self.indent -= 1;
        self.ints.truncate(visible.0);
        self.doubles.truncate(visible.1);
    }

    fn in_main(&self) -> bool {
        self.functions == 3
    }

    fn statement(&mut self, depth: usize) {
        // Só `main` imprime: duas chamadas na mesma expressão podem rodar em
        // qualquer ordem, e a saída denunciaria a escolha.
        let kinds = match (depth, self.in_main()) {
            (0, _) => 6,
            (_, false) => 11,
            _ => 12,
        };
        match self.below(kinds) {
            0 | 1 => {
                let (name, _) = self.pick_int();
                let value = self.int_expr(3);
                self.line(format!("{name} = {value};"));
            }
            2 => {
                let (name, _) = self.pick_int();
                let op = ["+=", "-=", "*=", "&=", "|=", "^="][self.below(6)];
                let value = self.int_expr(2);
                self.line(format!("{name} {op} {value};"));
            }
            3 => {
                let (name, _) = self.pick_int();
                let text = [
                    format!("{name}++;"),
                    format!("--{name};"),
                    format!("{name} <<= {};", self.below(7)),
                    format!("{name} >>= {};", self.below(7)),
                    format!("{name} /= {};", 1 + self.below(9)),
                    format!("{name} %= {};", 1 + self.below(9)),
                ];
                let index = self.below(text.len());
                self.line(&text[index]);
            }
            4 => {
                let index = self.below(self.doubles.len());
                let name = self.doubles[index].clone();
                let value = self.double_expr(2);
                self.line(format!("{name} = {value};"));
            }
            5 if self.in_main() => {
                let index = self.int_expr(1);
                let value = self.int_expr(2);
                let target = match self.below(6) {
                    0 => "pair.tag".to_string(),
                    1 => "at->wide".to_string(),
                    2 => format!("pair.small[({index}) & 1]"),
                    3 => format!("*(at->small + (({index}) & 1))"),
                    4 => format!("table[({index}) & 7]"),
                    _ => format!("*(&local[({index}) & 3] + 2)"),
                };
                self.line(format!("{target} = {value};"));
            }
            5 | 6 | 7 => {
                let cond = self.condition(2);
                self.line(format!("if ({cond}) {{"));
                self.block(depth.max(1));
                if self.below(2) == 0 {
                    self.line("} else {");
                    self.block(depth.max(1));
                }
                self.line("}");
            }
            8 | 9 => {
                let counter = self.fresh("i");
                let limit = 1 + self.below(6);
                match self.below(3) {
                    0 => self.line(format!(
                        "for (int {counter} = 0; {counter} < {limit}; {counter}++) {{"
                    )),
                    1 => {
                        self.line(format!("int {counter} = {limit};"));
                        self.line(format!("while ({counter}-- > 0) {{"));
                    }
                    _ => {
                        self.line(format!("int {counter} = 0;"));
                        self.line("do {");
                    }
                }
                let closes = if self.out.ends_with("do {\n") {
                    format!("}} while (++{counter} < {limit});")
                } else {
                    "}".to_string()
                };
                self.counters.push(counter);
                self.block(depth);
                if self.below(3) == 0 {
                    let cond = self.condition(1);
                    let jump = ["break", "continue"][self.below(2)];
                    self.line(format!("    if ({cond}) {jump};"));
                    let (name, _) = self.pick_int();
                    self.line(format!("    {name} ^= 1;"));
                }
                self.counters.pop();
                self.line(closes);
            }
            10 => {
                let value = self.int_expr(1);
                self.line(format!("switch (({value}) & 3) {{"));
                for case in 0..3 {
                    self.line(format!("case {case}:"));
                    self.block(depth);
                    if self.below(3) > 0 {
                        self.line("    break;");
                    }
                }
                self.line("default:");
                self.block(depth);
                self.line("}");
            }
            _ => {
                let (value, real) = (self.int_expr(2), self.double_expr(1));
                self.line(format!("printf(\"%ld %.8g\\n\", (long)({value}), {real});"));
            }
        }
    }

    fn pick_int(&mut self) -> (String, usize) {
        let index = self.below(self.ints.len());
        self.ints[index].clone()
    }

    fn condition(&mut self, depth: usize) -> String {
        if depth > 0 && self.below(3) == 0 {
            let (a, b) = (self.condition(depth - 1), self.condition(depth - 1));
            let op = ["&&", "||"][self.below(2)];
            return format!("({a}) {op} ({b})");
        }
        let op = ["<", "<=", ">", ">=", "==", "!="][self.below(6)];
        if self.below(4) == 0 {
            let (a, b) = (self.double_expr(1), self.double_expr(1));
            return format!("{a} {op} {b}");
        }
        let (a, b) = (self.int_expr(1), self.int_expr(1));
        format!("{a} {op} {b}")
    }

    fn int_expr(&mut self, depth: usize) -> String {
        if depth == 0 || self.below(5) == 0 {
            return match self.below(6) {
                0 => format!("({})", self.below(300) as i64 - 100),
                1 => ["2147483647", "4294967295u", "1L << 40", "0", "'A'", "65536"][self.below(6)]
                    .to_string(),
                2 if !self.counters.is_empty() => {
                    let index = self.below(self.counters.len());
                    self.counters[index].clone()
                }
                _ => self.pick_int().0,
            }
            .replace("1L << 40", "(1L << 40)");
        }
        let a = self.int_expr(depth - 1);
        let b = self.int_expr(depth - 1);
        match self.below(16) {
            0..=5 => {
                let op = ["+", "-", "*", "&", "|", "^"][self.below(6)];
                format!("({a} {op} {b})")
            }
            6 => format!("({a} / ((({b}) & 63) + 1))"),
            7 => format!("({a} % ((({b}) & 63) + 1))"),
            8 => format!("({a} << (({b}) & 15))"),
            9 => format!("({a} >> (({b}) & 15))"),
            10 => {
                let op = ["-", "~", "!"][self.below(3)];
                format!("({op}({a}))")
            }
            11 => {
                let ty = self.below(INTS.len());
                format!("(({})({a}))", INTS[ty].0)
            }
            12 => {
                let cond = self.condition(1);
                format!("(({cond}) ? {a} : {b})")
            }
            13 => {
                let cond = self.condition(1);
                format!("({cond})")
            }
            14 if self.functions > 0 => {
                let id = self.below(self.functions);
                let real = self.double_expr(0);
                format!("f{id}({a}, {b}, {real})")
            }
            _ => format!("table[({a}) & 7]"),
        }
    }

    /// Valores pequenos: sem estouro ao converter e sem dízimas que dependam de
    /// o gcc contrair operações.
    fn double_expr(&mut self, depth: usize) -> String {
        if depth == 0 || self.below(4) == 0 {
            if !self.doubles.is_empty() && self.below(2) == 0 {
                let index = self.below(self.doubles.len());
                return self.doubles[index].clone();
            }
            return ["0.5", "(-2.25)", "3.0", "1e3", "0.1"][self.below(5)].to_string();
        }
        let a = self.double_expr(depth - 1);
        match self.below(5) {
            0 => format!("(double)({})", self.int_expr(1)),
            1 => format!("(double)(float)({a})"),
            2 => format!("(-({a}))"),
            _ => {
                let b = self.double_expr(depth - 1);
                let op = ["+", "-", "*"][self.below(3)];
                format!("({a} {op} {b})")
            }
        }
    }
}
