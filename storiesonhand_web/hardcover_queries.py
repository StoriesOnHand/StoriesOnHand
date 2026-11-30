"""Read-only GraphQL queries adapted from Shelfmark reference source.

Original MIT notice: licenses/Shelfmark-MIT.txt. Source provenance is retained
in source-provenance.json; no upstream runtime/configuration is imported.
"""

SEARCH_FIELD_OPTIONS_QUERY = '\nquery SearchFieldOptions(\n    $query: String!,\n    $queryType: String!,\n    $limit: Int!,\n    $page: Int!,\n    $sort: String,\n    $fields: String,\n    $weights: String\n) {\n    search(\n        query: $query,\n        query_type: $queryType,\n        per_page: $limit,\n        page: $page,\n        sort: $sort,\n        fields: $fields,\n        weights: $weights\n    ) {\n        error\n        results\n    }\n}\n'

SERIES_BOOKS_BY_ID_QUERY = '\nquery GetSeriesBooks($seriesId: Int!, $limit: Int!, $offset: Int!) {\n    series(where: {id: {_eq: $seriesId}}, limit: 1) {\n        id\n        name\n        primary_books_count\n        book_series(\n            limit: $limit, offset: $offset,\n            where: {\n                book: {\n                    canonical_id: {_is_null: true},\n                    state: {_in: ["normalized", "normalizing"]}\n                }\n            }\n            order_by: [{position: asc_nulls_last}, {book_id: asc}]\n        ) {\n            position\n            book {\n                id\n                title\n                subtitle\n                slug\n                release_date\n                headline\n                description\n                pages\n                rating\n                ratings_count\n                users_count\n                compilation\n                editions_count\n                cached_image\n                cached_tags\n                cached_contributors\n                contributions(where: {contribution: {_eq: "Author"}}) {\n                    author {\n                        name\n                    }\n                }\n                featured_book_series {\n                    position\n                    series {\n                        id\n                        name\n                        primary_books_count\n                    }\n                }\n            }\n        }\n    }\n}\n'

AUTHOR_BOOKS_BY_ID_QUERY = '\nquery GetAuthorBooks($authorId: Int!, $limit: Int!, $offset: Int!) {\n    authors(where: {id: {_eq: $authorId}}, limit: 1) {\n        name\n        contributions(\n            where: {\n                contributable_type: {_eq: "Book"},\n                book: {\n                    canonical_id: {_is_null: true},\n                    state: {_in: ["normalized", "normalizing"]}\n                }\n            },\n            order_by: [\n                {book: {users_count: desc_nulls_last}},\n                {book: {ratings_count: desc_nulls_last}},\n                {book: {release_date: asc_nulls_last}},\n                {book: {id: asc}}\n            ],\n            limit: $limit,\n            offset: $offset\n        ) {\n            contribution\n            book {\n                id\n                title\n                subtitle\n                slug\n                release_date\n                headline\n                description\n                pages\n                rating\n                ratings_count\n                users_count\n                compilation\n                editions_count\n                cached_image\n                cached_tags\n                cached_contributors\n                contributions(where: {contribution: {_eq: "Author"}}) {\n                    author {\n                        name\n                    }\n                }\n                featured_book_series {\n                    position\n                    series {\n                        id\n                        name\n                        primary_books_count\n                    }\n                }\n            }\n        }\n        contributions_aggregate(\n            where: {\n                contributable_type: {_eq: "Book"},\n                book: {\n                    canonical_id: {_is_null: true},\n                    state: {_in: ["normalized", "normalizing"]}\n                }\n            }\n        ) {\n            aggregate {\n                count\n            }\n        }\n    }\n}\n'

# Native work reconciliation needs both series-entry and work compilation flags.
# Language/title/ISBN evidence comes from real editions, not a per-series list.
_RECONCILIATION_FIELDS = """                canonical_id
                alternative_titles
                editions(limit:24,order_by:[{users_count:desc},{id:asc}]) {
                    title isbn_10 isbn_13 original_book_id compilation
                    language { code2 code3 }
                }
"""
SERIES_BOOKS_BY_ID_QUERY = SERIES_BOOKS_BY_ID_QUERY.replace(
    "            position\n", "            position\n            compilation\n").replace(
    "                cached_tags\n", "                cached_tags\n" + _RECONCILIATION_FIELDS)
AUTHOR_BOOKS_BY_ID_QUERY = AUTHOR_BOOKS_BY_ID_QUERY.replace(
    "                cached_tags\n", "                cached_tags\n" + _RECONCILIATION_FIELDS)
