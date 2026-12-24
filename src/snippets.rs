//! Ready-made LaTeX for the Insert menu. `$1`, `$2`… are the places Tab visits.

pub struct Snippet {
    pub group: &'static str,
    pub label: &'static str,
    pub body: &'static str,
}

const fn snippet(group: &'static str, label: &'static str, body: &'static str) -> Snippet {
    Snippet { group, label, body }
}

pub const SNIPPETS: &[Snippet] = &[
    snippet("Figures", "Figure", "\\begin{figure}[htbp]\n  \\centering\n  \\includegraphics[width=\\linewidth]{${1:image}}\n  \\caption{${2:Caption}}\n  \\label{fig:${3:name}}\n\\end{figure}\n$0"),
    snippet("Figures", "Wide figure (both columns)", "\\begin{figure*}[t]\n  \\centering\n  \\includegraphics[width=\\textwidth]{${1:image}}\n  \\caption{${2:Caption}}\n  \\label{fig:${3:name}}\n\\end{figure*}\n$0"),
    snippet("Figures", "Two images side by side", "\\begin{figure}[htbp]\n  \\centering\n  \\begin{minipage}{0.48\\linewidth}\n    \\includegraphics[width=\\linewidth]{${1:left}}\n  \\end{minipage}\\hfill\n  \\begin{minipage}{0.48\\linewidth}\n    \\includegraphics[width=\\linewidth]{${2:right}}\n  \\end{minipage}\n  \\caption{${3:Caption}}\n  \\label{fig:${4:name}}\n\\end{figure}\n$0"),
    snippet("Figures", "TikZ drawing", "\\begin{tikzpicture}\n  \\node[draw] (${1:a}) {${2:First}};\n  \\node[draw, right=of ${1:a}] (${3:b}) {${4:Second}};\n  \\draw[->] (${1:a}) -- (${3:b});\n\\end{tikzpicture}\n$0"),
    snippet("Tables", "Table", "\\begin{table}[htbp]\n  \\centering\n  \\caption{${1:Caption}}\n  \\label{tab:${2:name}}\n  \\begin{tabularx}{\\linewidth}{lX}\n    \\toprule\n    ${3:Name} & ${4:Meaning} \\\\\\\\\n    \\midrule\n    $5 & \\\\\\\\\n    \\bottomrule\n  \\end{tabularx}\n\\end{table}\n$0"),
    snippet("Tables", "Wide table (both columns)", "\\begin{table*}[t]\n  \\centering\n  \\caption{${1:Caption}}\n  \\label{tab:${2:name}}\n  \\begin{tabularx}{\\textwidth}{lXX}\n    \\toprule\n    ${3:Name} & ${4:First} & ${5:Second} \\\\\\\\\n    \\midrule\n    $6 & & \\\\\\\\\n    \\bottomrule\n  \\end{tabularx}\n\\end{table*}\n$0"),
    snippet("Tables", "Long table (many pages)", "\\begin{xltabular}{\\linewidth}{lX}\n  \\caption{${1:Caption}}\\label{tab:${2:name}} \\\\\\\\\n  \\toprule\n  ${3:Name} & ${4:Meaning} \\\\\\\\\n  \\midrule\n  \\endfirsthead\n  \\toprule\n  ${3:Name} & ${4:Meaning} \\\\\\\\\n  \\midrule\n  \\endhead\n  \\bottomrule\n  \\endfoot\n  $5 & \\\\\\\\\n\\end{xltabular}\n$0"),
    snippet("Math", "Numbered equation", "\\begin{equation}\n  ${1:E = mc^2}\n  \\label{eq:${2:name}}\n\\end{equation}\n$0"),
    snippet("Math", "Aligned equations", "\\begin{align}\n  ${1:a} &= ${2:b} \\\\\\\\\n  ${3:c} &= ${4:d}\n\\end{align}\n$0"),
    snippet("Math", "Cases", "\\begin{equation}\n  ${1:f(x)} =\n  \\begin{cases}\n    ${2:0} & \\text{if } ${3:x < 0} \\\\\\\\\n    ${4:1} & \\text{otherwise}\n  \\end{cases}\n\\end{equation}\n$0"),
    snippet("Lists", "Bullet list", "\\begin{itemize}\n  \\item ${1:First}\n  \\item ${2:Second}\n\\end{itemize}\n$0"),
    snippet("Lists", "Numbered list", "\\begin{enumerate}\n  \\item ${1:First}\n  \\item ${2:Second}\n\\end{enumerate}\n$0"),
    snippet("Lists", "Description list", "\\begin{description}\n  \\item[${1:Term}] ${2:Meaning}\n\\end{description}\n$0"),
    snippet("Blocks", "Code listing", "\\begin{lstlisting}[language=${1:Python}, caption={${2:Caption}}, label={lst:${3:name}}]\n$4\n\\end{lstlisting}\n$0"),
    snippet("Blocks", "Algorithm", "\\begin{algorithm}\n  \\caption{${1:Name}}\n  \\label{alg:${2:name}}\n  \\begin{algorithmic}[1]\n    \\Require ${3:input}\n    \\State ${4:step}\n    \\State \\Return ${5:result}\n  \\end{algorithmic}\n\\end{algorithm}\n$0"),
    snippet("Blocks", "Quote", "\\begin{quote}\n  ${1:Text}\n\\end{quote}\n$0"),
    snippet("References", "Citation", "\\cite{$1}$0"),
    snippet("References", "Reference to a figure, table…", "\\ref{$1}$0"),
    snippet("References", "Footnote", "\\footnote{${1:Text}}$0"),
    snippet("References", "Web link", "\\href{${1:https://}}{${2:text}}$0"),
];
