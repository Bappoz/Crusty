# Otimização

**Status:** Concluída

Os passes reescrevem a [representação intermediária](intermediate-representation.md) para que o programa faça a mesma coisa com menos instruções. Dá para ver o efeito de cada nível no [playground](https://bappoz.github.io/Crusty/playground/?example=invariant) ou com `crusty arquivo.c --dump-ir -O2`.

## Níveis

| Nível | Passes |
|:---:|---|
| **`O0`** | Nenhum |
| **`O1`** | `constant-fold` e `dead-code-elimination` |
| **`O2`** | `O1`, `copy-propagation` e `common-subexpression-elimination` |
| **`O3`** | `O2`, `loop-invariant-code-motion` e `inlining` |

O `PassManager` repete a lista até nenhum passe mudar o programa (no máximo 20 rodadas), porque um passe abre caminho para outro. A partir de `O1` o backend também usa o alocador de registradores.

Todo passe implementa o mesmo *trait*:

```rust
pub trait OptPass {
    fn name(&self) -> &'static str;
    fn run(&self, program: &mut TacProgram) -> bool; // true se algo mudou
}
```

## Passes (`src/codegen/inter/opt/`)

- **`constant-fold`** calcula operações, conversões e desvios com operandos constantes, usando a mesma aritmética do interpretador (`src/ir/eval.rs`). Também simplifica `x + 0` e `x * 1` e troca multiplicação, divisão e resto sem sinal por potência de dois por deslocamentos e máscaras. Divisão por zero fica para a execução. Identidades não valem para ponto flutuante.
- **`dead-code-elimination`** remove blocos inalcançáveis, desvios redundantes, valores que ninguém lê e variáveis que só recebem escrita. Usa a análise de vivacidade de `src/codegen/inter/flow.rs`. Chamadas ficam, mesmo com o resultado descartado.
- **`copy-propagation`** troca uma cópia pelo valor original. Na função inteira, só para valores escritos uma única vez; dentro de um bloco, até a próxima escrita na origem ou no destino.
- **`common-subexpression-elimination`** reaproveita, dentro de um bloco, contas e leituras já feitas. Uma escrita por ponteiro ou uma chamada invalida as leituras que ela pode ter mudado.
- **`loop-invariant-code-motion`** encontra os laços pelos dominadores e leva para antes deles o que dá o mesmo resultado em toda volta. Divisão só sai se o divisor for constante e seguro, porque o laço pode não rodar nenhuma vez.
- **`inlining`** copia para dentro de quem chama as funções pequenas que não chamam outras funções do programa.

## Como os passes são conferidos

`src/tests/lower_test.rs` testa cada passe sozinho, inclusive os casos em que ele **não** pode agir. `tests/differential_test.rs` compara todos os níveis com o gcc em programas fixos e aleatórios.

## Limites

- A eliminação de subexpressões não atravessa blocos.
- O inlining não entra em funções que chamam outras funções do programa.
- Não há desenrolamento de laços nem vetorização.
