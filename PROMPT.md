## Preface

In the interest of good methodology, I am including my prompt as well as my selections to the AskUserQuestion tool. I would really appreciate any sort of feedback on my prompting if you (1) find this tool fun, interesting, or useful and (2) have observations on the quality of this prompt. For myself, I think it is a little too verbose & perhaps too task-oriented (rather than high-level vision with supplied constraints). I generally think I could move faster by being more qualitative and getting through the details with AskUserQuestion tool and iterating on the ultimate plan. I am learning good fundamentals as I go :) I did not include one-off bug fix prompts here because those are uninteresting

## Prompt

Can you please write me a program that does a handful of things? 1. parses data/tweets.js,
creating content addressable by the id field, and segments this into a json array, where each
record has {content: "...", timestamp: "...", id: "..."}. We need thread detection here, and
reply detection. Threads should be composed into one content block (so we have one json record
for a thread) and replies should be discarded (since we can't ID the content the post is
replying to).

That's the parse stage. Once we have our formatted data (we're using rust to rip through all
this data - do it in a file called format.rs) we can begin the fun part.

The goal of this project is to use Hegelian methodology to construct a rigorous portrait of the
self, which does not fall unfairly away from praise, or from criticism. For each tweet, we
will ask an LLM to initially classify it: "based on this content, do you expect the person who
wrote it to be Good or Bad?" We will then ask for the opposite read of whatever they initially
answered. (if they said Good, we will ask them for a read where the writer is Bad, and vice
versa). After retrieving this flavored read, we will ask them for a defense of their original
read against the bad read (not a defense per se, more like - "well, that seems plausible. why
did you originally answer <Good|Bad> then?". After we have both Good and Bad reads, plus the
initial classification, we will ask for a synthesis. "Here is a good and bad read of some
content, please synthesize these two perspectives to create a detailed psychological portrait"

Each tweet should go through this process, and we should end up with data like {content: "...",
timestamp: "...", id: "...", initial_class: "good|bad", pov_good: "...", pov_bad: "...",
pov_synthesis: "..."}. Also - completely distinct from this, we should ask a distinct question
to a neutral model - "can anything meaningful about the speaker be inferred from this content"
and compel a yes or no answer, adding a determined_meaningful: "true|false" value to the data
above. This is to save effort on follow up approaches, if we can prune meaningless tweets,
that's money and time saved.

That's the analysis stage. We should do this in a file called analysis.rs. Each tweet should be
converted from the output of format.rs into the output of analysis.rs. (use a central
orchestrator - orchestrator.rs - to handle iteration, keep flows in format.rs and analysis.rs
single-tweet for legibility)

Finally, we arrive to the merge stage. In this, we will incrementally combine insights. Pair
off analysis outputs, and ask for "psychological synthesis" - identifying all unique traits,
quirks, and tendencies. This synthesizer is the most experimental part of the project, so lets
start with basic combination. Give the synthesizing model both records in a structured way and
ask it to synthesize a conclusion. We should be tracking the binary tree of combinations in a
file, as well as tracking each individual state (this content again should be addressable by id
- for combined analysis, create a new uuid for each sub node) Ultimately we want an ultimate
synthesis of all combinations and we should get it, but we also (during development now) want
to inspect merges at any part of the tree. We can visualize it later, for now just record in a
sensible tree format. This should be done again in a file called merge.rs, representing a
single merge operation, tree.rs should handle the tree, and again orchestrator.rs should tie
the whole thing together.

Phew! That was a lot. Please enter plan mode following this context and use your
AskUserQuestion skill to ask any clarifying questions about how this ought to work.

## Q&A

## Plan

## Follow ups

- Hi, can we please add some new functionality to the analysis stage? so we have our analyzed/ default and we
chunk over every single tweet. that's great. but for testing I want to segment like, only tweets from "x" date
on. When we config this way, we should still write the analysis out to analyzed/ (as to not duplicate effort)
but we should also write results to a subfolder - analyzed/partial-<Date>/<tweet-id>.json. standard practice,
just double store the output. this process should also first look to see if an analysis is already generated in
analyzed/<tweet-id>.json. We should furthermore be able to look at partials in the merge step by passing the
folder name to the merge stage as an argument.
